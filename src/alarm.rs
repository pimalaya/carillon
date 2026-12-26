//! # Alarm
//!
//! The alarms of a watched calendar: the `VALARM`s of its events and
//! tasks (RFC 5545 3.6.6), resolved by ical-rs into firings over a
//! rolling horizon, which the firing thread ([`crate::firing`]) fires as
//! `on-alarm-trigger` when the wall clock reaches one.
//!
//! A calendar backend reads the bodies of its members into an
//! [`AlarmBook`], keyed by its own item id. A firing reached late fires
//! within the grace window only.
//!
//! ## An item asking for too much
//!
//! Whoever can put an event in the calendar decides how much work its
//! alarms are: an event every second, two thousand alarms on it, one
//! repeating without end. An item is given [`STEPS`] to be read, then as
//! many each time the firings are listed, in the steps ical-rs counts its
//! work in: one asking for more is logged and dropped, its alarms alone
//! lost.

use std::{collections::BTreeMap, str};

use ical::{
    alarm::IcalAlarms,
    component::{IcalComponent, IcalComponentKind, IcalComponentName},
    prop::{IcalProp, IcalPropKind, IcalPropName},
    recur::{IcalRecurDateTime, instant::IcalRecurInstant},
    tree::cst::IcalCst,
    tz::{IcalTz, IcalTzTransitions},
    tzdb,
    value::IcalValue,
};
use jiff::{Timestamp, tz::TimeZone};
use log::{debug, trace, warn};

/// How late a firing may be reached and still fire.
pub const GRACE: i64 = 15 * 60;
/// A day, in seconds.
const DAY: i64 = 86_400;
/// How many years past the current one the bundled zones are exact to.
const ZONE_YEARS: i16 = 10;
/// The steps an item may take to be read, then each time its firings are
/// listed: some 50 ms at most.
const STEPS: u64 = 1_000_000;
/// The steps a firing takes past those of ical-rs, its hook weighed in: an
/// item may fire every minute of the horizon, and twice that at most.
const FIRING_STEPS: u64 = 128;

/// One firing of one alarm, with what a hook says of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AlarmFiring {
    /// The backend's id of the item holding the alarm.
    pub id: String,
    /// The entity tag of the item, as it was read.
    pub etag: Option<String>,
    /// The `UID` of the event or task.
    pub uid: String,
    /// Whether the alarm belongs to an event or a task.
    pub kind: AlarmKind,
    /// The `SUMMARY` of the component holding the alarm.
    pub summary: Option<String>,
    /// The index of the alarm among the `VALARM`s of its component.
    pub alarm: usize,
    /// The alarm's own `UID` (RFC 9074 4), when it has one.
    pub alarm_uid: Option<String>,
    /// The identity of the override holding the alarm, `None` for the
    /// series' own.
    pub over: Option<String>,
    /// The identity of the occurrence the firing belongs to, `None` for
    /// an item that does not recur and for an absolute trigger.
    pub occurrence: Option<String>,
    /// The rank of the firing in its alarm's repetition, zero for the
    /// trigger itself.
    pub repeat: u32,
    /// What the alarm asks for.
    pub action: AlarmAction,
    /// When it fires, in seconds since the Unix epoch.
    pub trigger: i64,
    /// When the occurrence starts, for an event, or is due, for a task.
    pub at: Option<i64>,
}

impl AlarmFiring {
    /// What tells this firing apart from every other: an edit moving the
    /// alarm makes a new one, the trigger being part of it.
    ///
    /// The backend's item id is left out, a store synced anew numbering
    /// its items again: two items of one calendar holding the same `UID`
    /// fire one firing of an alarm instant once.
    pub fn key(&self) -> String {
        let over = self.over.as_deref().unwrap_or_default();
        let occurrence = self.occurrence.as_deref().unwrap_or_default();

        format!(
            "{}/{over}/{}/{occurrence}/{}@{}",
            self.uid, self.alarm, self.repeat, self.trigger
        )
    }

    /// Whether, reached at `now`, it is within the grace window.
    pub fn fires_at(&self, now: i64) -> bool {
        now - self.trigger <= GRACE
    }
}

/// The component an alarm belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlarmKind {
    /// A `VEVENT`.
    Event,
    /// A `VTODO`.
    Task,
}

impl AlarmKind {
    /// The word a hook reads it as.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Event => "event",
            Self::Task => "task",
        }
    }
}

/// The `ACTION` of an alarm that fires (RFC 5545 3.8.6.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlarmAction {
    /// A notification.
    Display,
    /// A notification with a sound.
    Audio,
}

impl AlarmAction {
    /// The action an `ACTION` value names, `None` for one that never
    /// fires here: `EMAIL` is the server's job.
    fn parse(action: &str) -> Option<Self> {
        if action.eq_ignore_ascii_case("DISPLAY") {
            Some(Self::Display)
        } else if action.eq_ignore_ascii_case("AUDIO") {
            Some(Self::Audio)
        } else {
            None
        }
    }

    /// The word a hook reads it as.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Display => "display",
            Self::Audio => "audio",
        }
    }
}

/// The items of one calendar holding an alarm, by the backend's key.
pub struct AlarmBook {
    items: BTreeMap<String, AlarmItem>,
    /// The zone a floating time resolves in, `None` reading it as UTC.
    floating: Option<IcalTzTransitions>,
    /// The year the bundled zones are exact to.
    through: i32,
}

impl AlarmBook {
    /// An empty book, floating times resolving in the system's zone.
    pub fn new() -> Self {
        let through = Timestamp::now()
            .to_zoned_datetime(TimeZone::UTC)
            .year()
            .saturating_add(ZONE_YEARS);
        let through = i32::from(through);

        let floating = TimeZone::system()
            .iana_name()
            .and_then(|name| tzdb::zone(name, through))
            .map(IcalTzTransitions::of_zone);

        Self {
            items: BTreeMap::new(),
            floating,
            through,
        }
    }

    /// Reads the body of the item at `key` again, keeping it only when it
    /// holds an alarm. `id` is what a hook names the item by.
    ///
    /// A body that is not UTF-8 or not iCalendar, or that takes too many
    /// steps to read, is logged and forgotten, never an error: one broken
    /// member must not stop the others.
    pub fn read(&mut self, key: &str, id: &str, etag: Option<&str>, body: &[u8]) {
        self.items.remove(key);

        let Ok(body) = str::from_utf8(body) else {
            warn!("body of calendar item {id} is not UTF-8");
            return;
        };

        if !body.to_ascii_uppercase().contains("BEGIN:VALARM") {
            return;
        }

        let cst = match IcalCst::parse(body) {
            Ok(cst) => cst,
            Err(err) => {
                warn!("cannot parse calendar item {id}: {err:?}");
                return;
            }
        };

        let ical = cst.decode();
        let mut steps = STEPS;

        let Some(series) = AlarmSeries::of_components(&ical.components, self.through, &mut steps)
        else {
            warn!("calendar item {id} takes too much work, its alarms will not fire");
            return;
        };

        if series.is_empty() {
            return;
        }

        trace!(
            "calendar item {id} holds {} series with alarms",
            series.len()
        );

        let item = AlarmItem {
            id: id.to_owned(),
            etag: etag.map(ToOwned::to_owned),
            series,
        };

        self.items.insert(key.to_owned(), item);
    }

    /// Forgets the item at `key`, as a removal does.
    pub fn forget(&mut self, key: &str) {
        self.items.remove(key);
    }

    /// How many items holding an alarm the book has.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Every firing over `[from, until)`, in time order, those that never
    /// fire left out: an alarm of a cancelled component or a completed
    /// task, one acknowledged at or after its trigger, and one neither
    /// `DISPLAY` nor `AUDIO`.
    ///
    /// An item taking too many steps is logged and forgotten until it is
    /// read again.
    pub fn firings(&mut self, from: i64, until: i64) -> Vec<AlarmFiring> {
        let mut firings = Vec::new();

        self.items.retain(|_, item| {
            let mut steps = STEPS;

            let Some(found) = item.firings(from, until, &mut self.floating, &mut steps) else {
                let id = &item.id;
                warn!("calendar item {id} takes too much work, its alarms will not fire");
                return false;
            };

            firings.extend(found);
            true
        });

        firings.sort_by(|a, b| (a.trigger, &a.id).cmp(&(b.trigger, &b.id)));
        firings
    }
}

/// One calendar item holding alarms.
struct AlarmItem {
    id: String,
    etag: Option<String>,
    /// Every `UID` its body holds alarms for.
    series: Vec<AlarmSeries>,
}

impl AlarmItem {
    /// The firings of this item over `[from, until)` that fire, `None` when
    /// they take more than `steps`.
    fn firings(
        &self,
        from: i64,
        until: i64,
        floating: &mut Option<IcalTzTransitions>,
        steps: &mut u64,
    ) -> Option<Vec<AlarmFiring>> {
        let mut firings = Vec::new();

        for series in &self.series {
            series.firings(self, from, until, floating, steps, &mut firings)?;
        }

        Some(firings)
    }
}

/// The alarms of one `UID`, with what a hook says of them.
struct AlarmSeries {
    uid: String,
    kind: AlarmKind,
    alarms: IcalAlarms,
    /// The components holding them, each by the identity of the override
    /// it is, `None` for the series.
    holders: BTreeMap<Option<IcalRecurDateTime>, AlarmHolder>,
}

/// A component holding alarms: the series, or one override.
struct AlarmHolder {
    summary: Option<String>,
    /// Whether it is cancelled, or a completed task.
    dropped: bool,
    /// Whether it is a task with a `DUE`, told by its due time.
    due: bool,
}

impl AlarmHolder {
    /// Reads what a hook says of a component of an item of `kind`.
    fn of(component: &IcalComponent<'_>, kind: AlarmKind) -> Self {
        let status = text(component, IcalPropKind::Status).unwrap_or_default();
        let cancelled = status.eq_ignore_ascii_case("CANCELLED");
        let completed = kind == AlarmKind::Task
            && (status.eq_ignore_ascii_case("COMPLETED")
                || prop(component, IcalPropKind::Completed).is_some());

        Self {
            summary: text(component, IcalPropKind::Summary).map(ToOwned::to_owned),
            dropped: cancelled || completed,
            due: kind == AlarmKind::Task && prop(component, IcalPropKind::Due).is_some(),
        }
    }
}

impl AlarmSeries {
    /// Reads every `UID` with a component holding an alarm, zones exact
    /// through a year, `None` when that takes more than `steps`.
    fn of_components(
        components: &[IcalComponent<'_>],
        through: i32,
        steps: &mut u64,
    ) -> Option<Vec<Self>> {
        let zones = tzdb::zones_within(components, through, steps)?;
        let mut uids: BTreeMap<&str, (AlarmKind, bool)> = BTreeMap::new();

        for component in components {
            if let Some(kind) = kind_of(component)
                && let Some(uid) = text(component, IcalPropKind::Uid)
            {
                let (_, alarm) = uids.entry(uid).or_insert((kind, false));
                *alarm |= holds_alarm(component);
            }
        }

        uids.into_iter()
            .filter(|(_, (_, alarm))| *alarm)
            .map(|(uid, (kind, _))| Self::of_uid(components, uid, kind, &zones, steps))
            .collect()
    }

    /// Reads the alarms of one `UID`, `None` when that takes more than
    /// `steps`.
    fn of_uid(
        components: &[IcalComponent<'_>],
        uid: &str,
        kind: AlarmKind,
        zones: &[IcalTz],
        steps: &mut u64,
    ) -> Option<Self> {
        let alarms = IcalAlarms::of_uid_within(components, uid, zones, steps)?;

        for problem in alarms.problems() {
            debug!(
                "alarm {} of {uid} fires nothing as written: {:?}",
                problem.alarm, problem.kind
            );
        }

        let holders = alarms
            .holders()
            .map(|(over, place)| (over, AlarmHolder::of(&components[place], kind)))
            .collect();

        Some(Self {
            uid: uid.to_owned(),
            kind,
            alarms,
            holders,
        })
    }

    /// Pushes the firings of this series over `[from, until)` that fire,
    /// `None` when that takes more than `steps`.
    fn firings(
        &self,
        item: &AlarmItem,
        from: i64,
        until: i64,
        floating: &mut Option<IcalTzTransitions>,
        steps: &mut u64,
        firings: &mut Vec<AlarmFiring>,
    ) -> Option<()> {
        let series = self.holders.get(&None);
        let zone = floating.as_ref().map(IcalTzTransitions::zone);

        for (firing, occurrence) in self.alarms.firings_within(from, until, zone, steps)? {
            let Some(action) = firing.action.as_deref().and_then(AlarmAction::parse) else {
                trace!(
                    "skip firing of {} with action {:?}",
                    self.uid, firing.action
                );
                continue;
            };

            if firing.acknowledged.is_some_and(|at| at >= firing.instant) {
                trace!("skip firing of {} acknowledged", self.uid);
                continue;
            }

            let holder = self.holders.get(&firing.over);

            if holder.is_some_and(|holder| holder.dropped) || series.is_some_and(|s| s.dropped) {
                trace!("skip firing of {} cancelled or completed", self.uid);
                continue;
            }

            let occurrence = match occurrence {
                Some(occurrence) => Some(occurrence),
                None => self.around(firing.instant, steps)?,
            };

            let due = holder.is_some_and(|holder| holder.due);
            let at = occurrence.map(|occurrence| start_of(&occurrence, due, floating));

            let summary = holder.and_then(|holder| holder.summary.as_ref());
            let texts = [Some(&item.id), item.etag.as_ref(), Some(&self.uid), summary];
            let texts: usize = texts.into_iter().flatten().map(String::len).sum();
            *steps = steps.saturating_sub(FIRING_STEPS + texts as u64 / 16);

            if *steps == 0 {
                return None;
            }

            firings.push(AlarmFiring {
                id: item.id.clone(),
                etag: item.etag.clone(),
                uid: self.uid.clone(),
                kind: self.kind,
                summary: summary.cloned(),
                alarm: firing.alarm,
                alarm_uid: firing.uid,
                over: firing.over.map(civil),
                occurrence: firing.occurrence.map(civil),
                repeat: firing.repeat,
                action,
                trigger: firing.instant,
                at,
            });
        }

        Some(())
    }

    /// The occurrence told of a firing counted from none, which an absolute
    /// trigger's is: the first from a week before it to a little over a
    /// year after it, the outer `None` when finding it takes more than
    /// `steps`.
    fn around(&self, instant: i64, steps: &mut u64) -> Option<Option<IcalRecurInstant>> {
        let (from, until) = (instant - 7 * DAY, instant + 400 * DAY);
        self.alarms.timeline().first_within(from, until, steps)
    }
}

/// When an occurrence starts, or is due, a floating time, which ical-rs
/// reads as if on UTC, read in its zone.
fn start_of(
    occurrence: &IcalRecurInstant,
    due: bool,
    floating: &mut Option<IcalTzTransitions>,
) -> i64 {
    let at = match due {
        true => occurrence.end,
        false => occurrence.start,
    };

    match floating {
        Some(zone) if occurrence.floating => {
            let local = IcalRecurDateTime::from_seconds(at);
            zone.resolve(local).literal_instant(local)
        }
        _ => at,
    }
}

/// Whether a component holds a `VALARM`.
fn holds_alarm(component: &IcalComponent<'_>) -> bool {
    component.components.iter().any(|child| {
        matches!(
            child.name,
            IcalComponentName::Kind(IcalComponentKind::VAlarm)
        )
    })
}

/// The kind of item a component is, `None` for one holding no alarm
/// that fires.
fn kind_of(component: &IcalComponent<'_>) -> Option<AlarmKind> {
    match component.name {
        IcalComponentName::Kind(IcalComponentKind::VEvent) => Some(AlarmKind::Event),
        IcalComponentName::Kind(IcalComponentKind::VTodo) => Some(AlarmKind::Task),
        _ => None,
    }
}

/// The first property of a kind a component carries.
fn prop<'a, 'v>(component: &'a IcalComponent<'v>, kind: IcalPropKind) -> Option<&'a IcalProp<'v>> {
    component
        .props
        .iter()
        .find(|prop| matches!(prop.name, IcalPropName::Kind(found) if found == kind))
}

/// The text of the first property of a kind, empty ones counting as none.
fn text<'a>(component: &'a IcalComponent<'_>, kind: IcalPropKind) -> Option<&'a str> {
    match &prop(component, kind)?.value {
        IcalValue::Text(text) if !text.0.is_empty() => Some(&text.0),
        _ => None,
    }
}

/// The civil text of an identity, as `2026-10-30T09:00:00`.
fn civil(id: IcalRecurDateTime) -> String {
    match Timestamp::from_second(id.seconds()) {
        Ok(at) => at.to_zoned_datetime(TimeZone::UTC).datetime().to_string(),
        Err(_) => id.seconds().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use crate::{
        alarm::*,
        firing::{Firing, FiringBook, FiringQueue},
    };

    /// An instant written in UTC, in seconds.
    fn at(time: &str) -> i64 {
        format!("2026-11-05T{time}Z")
            .parse::<Timestamp>()
            .unwrap()
            .as_second()
    }

    /// A calendar holding one component.
    fn calendar(component: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n{component}END:VCALENDAR\r\n"
        )
    }

    /// An event of `uid` starting at `start` (UTC, `HHMMSS`), with extra
    /// properties and alarms, each alarm an `ACTION` and a `TRIGGER`.
    fn event(uid: &str, start: &str, props: &str, alarms: &[(&str, &str)]) -> String {
        let alarms: String = alarms
            .iter()
            .map(|(action, trigger)| {
                format!("BEGIN:VALARM\r\nACTION:{action}\r\nDESCRIPTION:x\r\nTRIGGER:{trigger}\r\nEND:VALARM\r\n")
            })
            .collect();

        calendar(&format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261101T000000Z\r\nDTSTART:20261105T{start}Z\r\nDURATION:PT30M\r\nSUMMARY:Standup\r\n{props}{alarms}END:VEVENT\r\n"
        ))
    }

    /// A book holding `bodies`, each under its own key.
    fn book(bodies: &[(&str, &str)]) -> AlarmBook {
        let mut book = AlarmBook::new();

        for (key, body) in bodies {
            book.read(key, key, Some("etag"), body.as_bytes());
        }

        book
    }

    /// What an account holding the alarms of `book` fires.
    fn firing(book: AlarmBook) -> FiringBook {
        let mut firing = FiringBook::new();
        firing.alarms = book;
        firing
    }

    /// The alarm `firing` is, `None` for another kind.
    fn alarm(firing: &Firing) -> Option<&AlarmFiring> {
        match firing {
            Firing::Alarm(firing) => Some(firing),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    /// The `UID` of each alarm firing.
    fn uids(firings: &[Firing]) -> Vec<&str> {
        firings
            .iter()
            .filter_map(|firing| Some(alarm(firing)?.uid.as_str()))
            .collect()
    }

    #[test]
    fn a_firing_fires_at_its_trigger() {
        let mut book = firing(book(&[(
            "a",
            &event("standup", "090000", "", &[("DISPLAY", "-PT15M")]),
        )]));
        let mut queue = FiringQueue::new(at("08:00:00"));

        let pass = queue.pass(&mut book, true, at("08:00:00"));
        assert!(pass.due.is_empty());
        assert_eq!(at("08:45:00"), pass.wake);

        let pass = queue.pass(&mut book, false, at("08:45:00"));
        let [firing] = pass.due.as_slice() else {
            panic!("one firing expected, got {:?}", pass.due);
        };
        let firing = alarm(firing).unwrap();

        assert_eq!("standup", firing.uid);
        assert_eq!(Some("Standup"), firing.summary.as_deref());
        assert_eq!(Some("etag"), firing.etag.as_deref());
        assert_eq!(AlarmKind::Event, firing.kind);
        assert_eq!(AlarmAction::Display, firing.action);
        assert_eq!(at("08:45:00"), firing.trigger);
        assert_eq!(Some(at("09:00:00")), firing.at);
    }

    #[test]
    fn a_firing_that_never_fires_is_left_out() {
        let todo = calendar(
            "BEGIN:VTODO\r\nUID:t\r\nDTSTAMP:20261101T000000Z\r\nDUE:20261105T090000Z\r\nSTATUS:COMPLETED\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:x\r\nTRIGGER:-PT1H\r\nEND:VALARM\r\nEND:VTODO\r\n",
        );

        for body in [
            event(
                "c",
                "090000",
                "STATUS:CANCELLED\r\n",
                &[("DISPLAY", "-PT15M")],
            ),
            event("e", "090000", "", &[("EMAIL", "-PT15M")]),
            event(
                "k",
                "090000",
                "",
                &[("DISPLAY", "-PT15M\r\nACKNOWLEDGED:20261105T084600Z")],
            ),
            todo,
        ] {
            let mut book = book(&[("x", &body)]);
            assert!(
                book.firings(at("00:00:00"), at("23:00:00")).is_empty(),
                "{body}"
            );
        }
    }

    #[test]
    fn a_restart_fires_nothing_before_its_start() {
        let mut book = firing(book(&[(
            "a",
            &event("standup", "090000", "", &[("DISPLAY", "-PT15M")]),
        )]));
        let mut queue = FiringQueue::new(at("08:50:00"));

        let pass = queue.pass(&mut book, true, at("08:50:00"));

        assert!(pass.due.is_empty());
        assert!(pass.late.is_empty());
    }

    #[test]
    fn a_firing_beyond_the_horizon_is_queued_once_reached() {
        let body = calendar(
            "BEGIN:VEVENT\r\nUID:far\r\nDTSTAMP:20261101T000000Z\r\nDTSTART:20261108T090000Z\r\nDURATION:PT30M\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:x\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\n",
        );
        let mut book = firing(book(&[("far", &body)]));
        let mut queue = FiringQueue::new(at("08:00:00"));

        let first = queue.pass(&mut book, true, at("08:00:00"));
        assert!(first.due.is_empty());

        // NOTE: two days on, the half-horizon rebuild reaches it.
        queue.pass(&mut book, false, at("08:00:00") + 2 * DAY);

        let reached = queue.pass(&mut book, false, at("08:45:00") + 3 * DAY);
        assert_eq!(vec!["far"], uids(&reached.due));
    }

    #[test]
    fn a_late_firing_fires_within_the_grace_window_only() {
        let mut book = firing(book(&[
            ("a", &event("near", "090000", "", &[("DISPLAY", "-PT15M")])),
            ("b", &event("early", "021000", "", &[("DISPLAY", "-PT10M")])),
        ]));

        let mut queue = FiringQueue::new(at("00:00:00"));
        queue.pass(&mut book, true, at("00:00:00"));

        // NOTE: asleep from 01:00 to 08:55, the queue built before.
        let pass = queue.pass(&mut book, false, at("08:55:00"));

        assert_eq!(vec!["near"], uids(&pass.due));
        assert_eq!(vec!["early"], uids(&pass.late));
    }

    #[test]
    fn a_firing_never_fires_twice() {
        let mut book = firing(book(&[(
            "a",
            &event("standup", "090000", "", &[("DISPLAY", "-PT15M")]),
        )]));
        let mut queue = FiringQueue::new(at("08:00:00"));

        queue.pass(&mut book, true, at("08:00:00"));
        assert_eq!(1, queue.pass(&mut book, false, at("08:45:00")).due.len());
        assert!(queue.pass(&mut book, true, at("08:46:00")).due.is_empty());
    }

    /// A store synced anew numbers its items again: the same body read
    /// under another key is the same firing, which never fires twice.
    #[test]
    fn a_firing_read_again_under_another_key_never_fires_twice() {
        let body = event("standup", "090000", "", &[("DISPLAY", "-PT15M")]);
        let mut queue = FiringQueue::new(at("08:00:00"));

        let mut one = firing(book(&[("1", &body)]));
        queue.pass(&mut one, true, at("08:00:00"));
        assert_eq!(1, queue.pass(&mut one, false, at("08:45:00")).due.len());

        let mut two = firing(book(&[("2", &body)]));
        let pass = queue.pass(&mut two, true, at("08:46:00"));
        assert!(pass.due.is_empty(), "{:?}", pass.due);
    }

    #[test]
    fn an_edit_moves_its_alarm_and_a_removal_drops_it() {
        let mut book = firing(book(&[(
            "a",
            &event("standup", "090000", "", &[("DISPLAY", "-PT15M")]),
        )]));
        let mut queue = FiringQueue::new(at("08:00:00"));
        queue.pass(&mut book, true, at("08:00:00"));

        let moved = event("standup", "100000", "", &[("DISPLAY", "-PT15M")]);
        book.alarms.read("a", "a", None, moved.as_bytes());
        queue.pass(&mut book, true, at("08:01:00"));

        assert!(queue.pass(&mut book, false, at("08:45:00")).due.is_empty());
        assert_eq!(1, queue.pass(&mut book, false, at("09:45:00")).due.len());

        let added = event("other", "110000", "", &[("AUDIO", "-PT15M")]);
        book.alarms.read("b", "b", None, added.as_bytes());
        book.alarms.forget("b");
        queue.pass(&mut book, true, at("09:46:00"));

        assert!(queue.pass(&mut book, false, at("10:45:00")).due.is_empty());
    }

    #[test]
    fn an_event_gaining_an_alarm_is_read_again() {
        let mut book = book(&[("a", &event("standup", "090000", "", &[]))]);
        assert_eq!(0, book.len());

        let alarmed = event("standup", "090000", "", &[("DISPLAY", "-PT10M")]);
        book.read("a", "a", None, alarmed.as_bytes());

        let firings = book.firings(at("00:00:00"), at("23:00:00"));
        assert_eq!(
            vec![at("08:50:00")],
            firings.iter().map(|f| f.trigger).collect::<Vec<_>>()
        );
    }

    /// io-webdav hands back `calendar-data` whole, the indentation of a
    /// pretty-printed report included, and carillon reads it untrimmed.
    #[test]
    fn a_body_read_whole_keeps_its_alarm() {
        let body = event("standup", "090000", "", &[("DISPLAY", "-PT15M")]);
        let book = book(&[("a", &format!("\n      {body}    "))]);

        assert_eq!(1, book.len());
    }

    /// Whoever can put an event in the calendar must not silence the others.
    #[test]
    fn an_item_asking_for_too_much_silences_no_other() {
        let dentist = event("dentist", "090000", "", &[("DISPLAY", "-PT15M")]);
        let secondly = "RRULE:FREQ=SECONDLY\r\n";
        let minutely = "RRULE:FREQ=MINUTELY\r\n";
        let removed = "RRULE:FREQ=DAILY\r\nEXRULE:FREQ=SECONDLY\r\n";
        let nagging = ("DISPLAY", "-PT5M\r\nREPEAT:4294967295\r\nDURATION:PT1S");
        let absolute = (
            "DISPLAY",
            "20261105T080000Z\r\nREPEAT:1000\r\nDURATION:PT1S",
        );
        let soon = ("DISPLAY", "-PT5M");

        for body in [
            event("plain", "000000", secondly, &[soon]),
            event("long", "000000", minutely, &[soon]).replace("PT30M", "P3650000D"),
            event("removed", "000000", removed, &[soon]),
            event("nagging", "000000", minutely, &[nagging; 20]),
            event("far", "000000", minutely, &[("DISPLAY", "-P36500D")]),
            event("many", "000000", minutely, &[("DISPLAY", "-P399D"); 2_000]),
            event("absolute", "000000", minutely, &[absolute; 20])
                .replace("TRIGGER:", "TRIGGER;VALUE=DATE-TIME:"),
        ] {
            let mut book = book(&[("a", &body), ("b", &dentist)]);
            let firings = book.firings(at("00:00:00"), at("23:00:00"));
            let told = firings.iter().find(|firing| firing.uid == "dentist");

            assert_eq!(Some(at("08:45:00")), told.map(|firing| firing.trigger));
        }
    }

    #[test]
    fn an_item_asking_for_too_much_is_forgotten_until_it_changes() {
        let alarms = [("DISPLAY", "-PT5M")];
        let costly = event("standup", "090000", "RRULE:FREQ=SECONDLY\r\n", &alarms);
        let mut book = book(&[("a", &costly)]);
        assert_eq!(1, book.len());

        let fired = |book: &mut AlarmBook| book.firings(at("00:00:00"), at("23:00:00")).len();
        assert_eq!(0, fired(&mut book));
        assert_eq!(0, book.len());

        book.read(
            "a",
            "a",
            None,
            event("standup", "090000", "", &alarms).as_bytes(),
        );
        assert_eq!(1, fired(&mut book));
    }

    #[test]
    fn an_event_every_minute_fires_every_time() {
        let every = "RRULE:FREQ=MINUTELY\r\n";
        let mut book = book(&[("a", &event("tea", "000000", every, &[("AUDIO", "PT0S")]))]);
        let from = at("00:00:00");

        assert_eq!(2_880, book.firings(from, from + 2 * DAY).len());
    }

    #[test]
    fn a_lone_event_fires_however_far_its_alarm() {
        let start = at("09:00:00");
        let trigger = start - 500 * DAY;
        let mut book = book(&[("a", &event("trip", "090000", "", &[("DISPLAY", "-P500D")]))]);

        let firings = book.firings(trigger, trigger + DAY);
        let told: Vec<_> = firings.iter().map(|f| (f.trigger, f.at)).collect();
        assert_eq!(vec![(trigger, Some(start))], told);
    }

    #[test]
    fn of_two_revisions_of_an_occurrence_the_last_is_told() {
        let over = |sequence: u8, summary: &str| {
            format!(
                "BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261101T000000Z\r\nSEQUENCE:{sequence}\r\nRECURRENCE-ID:20261105T090000Z\r\nDTSTART:20261105T100000Z\r\nSUMMARY:{summary}\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\n"
            )
        };
        let series = event("standup", "090000", "RRULE:FREQ=WEEKLY\r\n", &[]);
        let body = series.replace(
            "END:VCALENDAR",
            &format!("{}{}END:VCALENDAR", over(1, "First"), over(2, "Second")),
        );
        let mut book = book(&[("a", &body)]);

        let firings = book.firings(at("00:00:00"), at("23:00:00"));
        let told: Vec<_> = firings
            .iter()
            .map(|firing| (firing.trigger, firing.summary.as_deref()))
            .collect();
        assert_eq!(vec![(at("09:45:00"), Some("Second"))], told);
    }
}
