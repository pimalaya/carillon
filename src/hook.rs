//! # Hook
//!
//! The runner firing the desktop notification and the shell command a
//! change is configured to trigger.
//!
//! Which hook a change calls for is its backend's to answer, the tables
//! being named after the domain each backend holds; what arrives here is
//! the hook that answer resolved to, so one runner serves them all.
//!
//! Summaries and bodies are pimalaya-config notification templates, in
//! the shell's syntax (`$name`, `${name}`, `${name:-default}`), and the
//! same camelCase variables are exported as environment variables on the
//! spawned command, so both shapes template against one vocabulary.
//!
//! A failing hook is handed back to the watch, which prints it as an
//! event and goes on, since a broken script must not stop the watch. The
//! command is handed back too, as a [`HookJob`], for [`command`] to run
//! off the watch.

pub mod command;

use std::collections::BTreeMap;

use anyhow::{Error, Result, bail};
use io_free::run::Run;
#[cfg(birthday)]
use jiff::civil::Date;
#[cfg(alarm)]
use jiff::{Timestamp, tz::TimeZone};
use log::{trace, warn};
use pimalaya_config::{
    command::{CommandConfig, Timeout},
    notify::{Notification, NotificationTemplate},
};
use schemars::JsonSchema;
use serde::Serialize;

#[cfg(alarm)]
use crate::alarm::{AlarmAction, AlarmFiring};
use crate::{
    app,
    config::{FlagHook, Hook, ItemHook},
    event::{ItemSummary, WatchEvent},
};
#[cfg(birthday)]
use crate::{birthday::BirthdayFiring, config::BirthdayHook};

/// The one variable every backend means the same way.
const ID_VAR: &str = "id";
/// The collection the event is about, whatever its backend calls it, so
/// one hook runner reads every domain under one name.
const COLLECTION_VAR: &str = "collection";
/// What a flag hook adds: the one flag its firing is about.
const FLAG_VAR: &str = "flag";
/// What an arrival adds, where its backend can read an envelope.
///
/// Nothing else resolves one, so nothing else may name these.
const ENVELOPE_VARS: &[&str] = &[
    "subject",
    "date",
    "sender",
    "senderName",
    "senderAddress",
    "recipient",
    "recipientName",
    "recipientAddress",
];
/// What an alarm hook adds: the firing, and the item holding it.
const ALARM_VARS: &[&str] = &[
    "etag",
    "uid",
    "kind",
    "summary",
    "recurrenceId",
    "alarm",
    "alarmUid",
    "action",
    "trigger",
    "at",
];
/// What a birthday hook adds: the date, and the card stating it.
const BIRTHDAY_VARS: &[&str] = &["uid", "name", "kind", "date", "age", "late"];
/// The sound an `AUDIO` alarm asks the notification for, from the
/// freedesktop sound naming specification.
#[cfg(alarm)]
const ALARM_SOUND: &str = "alarm-clock-elapsed";

/// Which of its two reactions a hook failed to run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HookReaction {
    /// The desktop notification.
    Notify,
    /// The command.
    Command,
}

/// One reaction of a hook that failed, for the watch to report.
pub struct HookFailure {
    /// The reaction that failed.
    pub reaction: HookReaction,
    /// Why it failed.
    pub error: Error,
}

/// What firing a hook did at once, and the command it leaves to run.
#[derive(Default)]
pub struct HookFired {
    /// The reactions that failed at once, the notification's.
    pub failures: Vec<HookFailure>,
    /// The command to run, with the variables it runs with.
    pub command: Option<HookJob>,
}

/// A hook command and the variables its environment holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HookJob {
    /// The command.
    pub command: CommandConfig,
    /// How long it may run, none meaning until it ends.
    pub timeout: Option<Timeout>,
    /// The variables, by name.
    pub vars: Vec<(&'static str, String)>,
}

/// The collection a watch is on: what its backend calls it, and which one
/// it is.
///
/// The name travels with the value because it is the backend's word, not
/// carillon's: mail watches a `mailbox`, CalDAV a `calendar`, CardDAV an
/// `addressbook`.
#[derive(Clone, Copy)]
pub struct HookCollection<'a> {
    /// The word the backend names its collection with.
    pub name: &'static str,
    /// The collection itself, as the account configured it.
    pub value: &'a str,
}

/// What a hook's notification may name, which is what its event carries
/// and no more.
///
/// Both halves of the contract: the loader expands a template against it
/// to refuse a name no firing could ever fill, and the runner seeds it
/// empty so a legitimate name absent from one item expands to nothing.
#[derive(Clone, Copy)]
pub struct Vocabulary {
    /// What this backend calls the collection it watches.
    collection: &'static str,
    /// Whether an arrival's envelope is resolved for this hook.
    envelope: bool,
    /// Whether this hook is about one flag.
    flag: bool,
    /// Whether this hook is about one alarm firing.
    alarm: bool,
    /// Whether this hook is about one date of a card.
    birthday: bool,
}

impl Vocabulary {
    /// An item hook with nothing to resolve: a removal, an edit, or an
    /// arrival on a backend that reads no envelope.
    pub const fn item(collection: &'static str) -> Self {
        Self {
            collection,
            envelope: false,
            flag: false,
            alarm: false,
            birthday: false,
        }
    }

    /// An item hook on a backend that resolves an arrival's envelope.
    pub const fn resolved(collection: &'static str) -> Self {
        Self {
            collection,
            envelope: true,
            flag: false,
            alarm: false,
            birthday: false,
        }
    }

    /// A flag hook.
    pub const fn flag(collection: &'static str) -> Self {
        Self {
            collection,
            envelope: false,
            flag: true,
            alarm: false,
            birthday: false,
        }
    }

    /// An alarm hook.
    #[cfg(alarm)]
    pub const fn alarm(collection: &'static str) -> Self {
        Self {
            collection,
            envelope: false,
            flag: false,
            alarm: true,
            birthday: false,
        }
    }

    /// A birthday hook.
    #[cfg(birthday)]
    pub const fn birthday(collection: &'static str) -> Self {
        Self {
            collection,
            envelope: false,
            flag: false,
            alarm: false,
            birthday: true,
        }
    }

    /// The names this vocabulary holds.
    fn names(&self) -> impl Iterator<Item = &'static str> {
        let envelope: &[&str] = if self.envelope { ENVELOPE_VARS } else { &[] };
        let flag = self.flag.then_some(FLAG_VAR);
        let alarm: &[&str] = if self.alarm { ALARM_VARS } else { &[] };
        let birthday: &[&str] = if self.birthday { BIRTHDAY_VARS } else { &[] };

        [ID_VAR, COLLECTION_VAR, self.collection]
            .into_iter()
            .chain(envelope.iter().copied())
            .chain(flag)
            .chain(alarm.iter().copied())
            .chain(birthday.iter().copied())
    }

    /// The names, rendered the way a template writes them, for an
    /// error that has to say what was allowed instead.
    fn rendered(&self) -> String {
        self.names()
            .map(|name| format!("${name}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Refuses a notification naming anything its hook cannot fill, a
/// default or not: a template's default stands in for an empty value,
/// never for a name the hook does not have.
pub fn validate(
    notify: Option<&NotificationTemplate>,
    vocabulary: Vocabulary,
    hook: &str,
) -> Result<()> {
    let Some(notify) = notify else {
        return Ok(());
    };

    if let Err(err) = notify.check(|name| vocabulary.names().any(|known| known == name)) {
        bail!(
            "{hook}.notify: {err}. This hook can use {}",
            vocabulary.rendered()
        );
    }

    Ok(())
}

/// Fires `hook` for `event`, with the summary a resolved arrival carries,
/// handing back the reactions that failed and the command to run.
pub fn run(
    hook: Hook<'_>,
    event: &WatchEvent,
    collection: HookCollection<'_>,
    summary: Option<&ItemSummary>,
) -> HookFired {
    trace!("dispatch event: {event:?}");

    match hook {
        Hook::Item(hook) => run_item_hook(hook, item_vars(event.id(), collection, summary)),
        #[allow(unreachable_patterns)]
        Hook::Flag(hook) => match event {
            WatchEvent::FlagAdded { id, flag, .. } | WatchEvent::FlagRemoved { id, flag, .. } => {
                run_flag_hook(hook, id, collection, flag)
            }
            // NOTE: unreachable by construction, a flag hook being what
            // only a flag event resolves to.
            event => {
                warn!("flag hook resolved for {event:?}, skipping");
                HookFired::default()
            }
        },
    }
}

/// Fires an item-level hook.
fn run_item_hook(hook: &ItemHook, vars: BTreeMap<&'static str, String>) -> HookFired {
    fire(
        hook.notify.as_ref(),
        hook.command.as_ref(),
        hook.timeout,
        &vars,
    )
}

/// Fires a flag-level hook for the flag that moved, through its filter.
fn run_flag_hook(
    hook: &FlagHook,
    id: &str,
    collection: HookCollection<'_>,
    flag: &str,
) -> HookFired {
    if !hook.flags.is_empty() && !matches_filter(hook, flag) {
        trace!("flag hook skipped: `{flag}` is not in the filter");
        return HookFired::default();
    }

    let mut vars = seeded(Vocabulary::flag(collection.name));
    vars.insert(ID_VAR, id.to_string());
    vars.insert(COLLECTION_VAR, collection.value.to_string());
    vars.insert(collection.name, collection.value.to_string());
    vars.insert(FLAG_VAR, flag.to_string());

    fire(
        hook.notify.as_ref(),
        hook.command.as_ref(),
        hook.timeout,
        &vars,
    )
}

/// The variables an item-level hook templates against.
///
/// The envelope ones carry a value only for a resolved arrival and are
/// present and empty otherwise: an envelope with no `From`, or a failed
/// resolution, leaves a gap rather than dropping the notification.
fn item_vars(
    id: &str,
    collection: HookCollection<'_>,
    summary: Option<&ItemSummary>,
) -> BTreeMap<&'static str, String> {
    let mut vars = seeded(Vocabulary::resolved(collection.name));
    vars.insert(ID_VAR, id.to_string());
    vars.insert(COLLECTION_VAR, collection.value.to_string());
    vars.insert(collection.name, collection.value.to_string());

    let Some(summary) = summary else {
        return vars;
    };

    if let Some(subject) = &summary.subject {
        vars.insert("subject", subject.clone());
    }

    if let Some(date) = &summary.date {
        vars.insert("date", date.clone());
    }

    insert_party(
        &mut vars,
        ("sender", "senderName", "senderAddress"),
        summary.from_name.as_deref(),
        summary.from_addr.as_deref(),
    );
    insert_party(
        &mut vars,
        ("recipient", "recipientName", "recipientAddress"),
        summary.to_name.as_deref(),
        summary.to_addr.as_deref(),
    );

    vars
}

/// A map holding every name `vocabulary` allows, all empty, for the
/// caller to overwrite with whatever it resolved.
fn seeded(vocabulary: Vocabulary) -> BTreeMap<&'static str, String> {
    vocabulary
        .names()
        .map(|name| (name, String::new()))
        .collect()
}

/// Inserts the three variables naming one party: combined, name, address.
fn insert_party(
    vars: &mut BTreeMap<&'static str, String>,
    keys: (&'static str, &'static str, &'static str),
    name: Option<&str>,
    address: Option<&str>,
) {
    let (combined_key, name_key, address_key) = keys;

    if let Some(name) = name {
        vars.insert(name_key, name.to_string());
    }

    if let Some(address) = address {
        vars.insert(address_key, address.to_string());
    }

    let combined = match (name, address) {
        (Some(name), Some(address)) => format!("{name} <{address}>"),
        (None, Some(address)) => address.to_string(),
        (Some(name), None) => name.to_string(),
        (None, None) => return,
    };

    vars.insert(combined_key, combined);
}

/// Fires `on-alarm-trigger` for one firing of an alarm of `collection`.
///
/// Times reach the hook as RFC 3339 in the system's zone, and an `AUDIO`
/// alarm's notification asks for the freedesktop alarm sound. Hands back
/// the reactions that failed and the command to run.
#[cfg(alarm)]
pub fn run_alarm(
    hook: &ItemHook,
    collection: HookCollection<'_>,
    firing: &AlarmFiring,
) -> HookFired {
    let zone = TimeZone::system();
    let mut vars = seeded(Vocabulary::alarm(collection.name));

    vars.insert(ID_VAR, firing.id.clone());
    vars.insert(COLLECTION_VAR, collection.value.to_string());
    vars.insert(collection.name, collection.value.to_string());
    vars.insert("etag", firing.etag.clone().unwrap_or_default());
    vars.insert("uid", firing.uid.clone());
    vars.insert("kind", firing.kind.as_str().to_string());
    vars.insert("summary", firing.summary.clone().unwrap_or_default());
    vars.insert(
        "recurrenceId",
        firing.occurrence.clone().unwrap_or_default(),
    );
    vars.insert("alarm", firing.alarm.to_string());
    vars.insert("alarmUid", firing.alarm_uid.clone().unwrap_or_default());
    vars.insert("action", firing.action.as_str().to_string());
    vars.insert("trigger", rfc3339(firing.trigger, &zone));
    vars.insert(
        "at",
        firing.at.map(|at| rfc3339(at, &zone)).unwrap_or_default(),
    );

    fire_with(
        hook.notify.as_ref(),
        hook.command.as_ref(),
        hook.timeout,
        &vars,
        alarm_sound(firing),
    )
}

/// Fires `on-birthday-trigger` for one firing of a date of `collection`,
/// reached on the local day `today`, handing back the reactions that
/// failed and the command to run.
#[cfg(birthday)]
pub fn run_birthday(
    hook: &BirthdayHook,
    collection: HookCollection<'_>,
    firing: &BirthdayFiring,
    today: Date,
) -> HookFired {
    let mut vars = seeded(Vocabulary::birthday(collection.name));

    vars.insert(ID_VAR, firing.id.clone());
    vars.insert(COLLECTION_VAR, collection.value.to_string());
    vars.insert(collection.name, collection.value.to_string());
    vars.insert("uid", firing.uid.clone());
    vars.insert("name", firing.name.clone().unwrap_or_default());
    vars.insert("kind", firing.kind.as_str().to_string());
    vars.insert("date", firing.date.clone());
    vars.insert(
        "age",
        firing.age.map(|age| age.to_string()).unwrap_or_default(),
    );
    vars.insert("late", firing.late(today).to_string());

    fire(
        hook.notify.as_ref(),
        hook.command.as_ref(),
        hook.timeout,
        &vars,
    )
}

/// An instant as RFC 3339 with the offset `zone` has then, empty when it
/// is out of range.
#[cfg(alarm)]
pub fn rfc3339(instant: i64, zone: &TimeZone) -> String {
    match Timestamp::from_second(instant) {
        Ok(at) => at
            .to_zoned_datetime(zone.clone())
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string(),
        Err(_) => String::new(),
    }
}

/// The sound the notification of `firing` asks for: the freedesktop alarm
/// sound for an `AUDIO` alarm, none otherwise.
#[cfg(alarm)]
fn alarm_sound(firing: &AlarmFiring) -> Option<&'static str> {
    (firing.action == AlarmAction::Audio).then_some(ALARM_SOUND)
}

/// Shows the notification a hook can carry and hands back its command.
fn fire(
    notify: Option<&NotificationTemplate>,
    command: Option<&CommandConfig>,
    timeout: Option<Timeout>,
    vars: &BTreeMap<&'static str, String>,
) -> HookFired {
    fire_with(notify, command, timeout, vars, None)
}

/// Shows the notification a hook can carry, asking for `sound` when one
/// is given, and hands back its command with the variables.
fn fire_with(
    notify: Option<&NotificationTemplate>,
    command: Option<&CommandConfig>,
    timeout: Option<Timeout>,
    vars: &BTreeMap<&'static str, String>,
    sound: Option<&'static str>,
) -> HookFired {
    let mut failures = Vec::new();

    if let Some(notify) = notify
        && let Err(error) = fire_notification(notify, vars, sound)
    {
        let reaction = HookReaction::Notify;
        failures.push(HookFailure { reaction, error });
    }

    let command = command.map(|command| HookJob {
        command: command.clone(),
        timeout,
        vars: vars
            .iter()
            .map(|(name, value)| (*name, value.clone()))
            .collect(),
    });

    HookFired { failures, command }
}

/// Expands the template and sends the desktop notification, asking for
/// `sound` when one is given, through the notify module of an app of its
/// own.
fn fire_notification(
    template: &NotificationTemplate,
    vars: &BTreeMap<&'static str, String>,
    sound: Option<&'static str>,
) -> Result<()> {
    let notification = notification(template, vars, sound)?;

    if let Err(err) = app::boot().run(|io| notification.send(io)) {
        bail!("Cannot show notification: {err}");
    }

    Ok(())
}

/// The notification `template` expands to with `vars`, asking for `sound`
/// when one is given.
fn notification(
    template: &NotificationTemplate,
    vars: &BTreeMap<&'static str, String>,
    sound: Option<&'static str>,
) -> Result<Notification> {
    let mut notification = template.render(|name| vars.get(name).cloned())?;
    notification.sound_name = sound.map(String::from);
    Ok(notification)
}

/// Whether `flag` matches one of the filter's names, with or without an
/// IMAP backslash or a keyword dollar.
fn matches_filter(hook: &FlagHook, flag: &str) -> bool {
    let stripped = flag.trim_start_matches(['\\', '$']);

    hook.flags
        .iter()
        .any(|name| name.eq_ignore_ascii_case(flag) || name.eq_ignore_ascii_case(stripped))
}

#[cfg(test)]
mod tests {
    #[cfg(all(any(alarm, birthday), unix))]
    use std::{fs, thread, time::Duration};

    #[cfg(all(any(alarm, birthday), unix))]
    use tempfile::tempdir;

    use crate::{event::WatchDomain, hook::*};

    fn notified(body: &str) -> NotificationTemplate {
        NotificationTemplate::new("something happened", body).expect("build the template")
    }

    /// Firing a hook runs no command: it hands the command back with the
    /// event's variables, for the hook commands to run off the watch.
    #[test]
    fn a_hook_hands_its_command_back_with_its_variables() {
        let command = CommandConfig::Shell(String::from("sleep 30"));
        let hook = ItemHook {
            notify: None,
            command: Some(command.clone()),
            timeout: None,
        };
        let event = WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: String::from("1"),
        };
        let collection = HookCollection {
            name: "mailbox",
            value: "INBOX",
        };

        let fired = run(Hook::Item(&hook), &event, collection, None);

        assert!(fired.failures.is_empty());
        let job = fired.command.expect("a command");
        assert_eq!(command, job.command);
        assert!(job.vars.contains(&("id", String::from("1"))));
        assert!(job.vars.contains(&("mailbox", String::from("INBOX"))));
    }

    /// The regression this validation exists for: a removal whose body
    /// asked for an envelope fired nothing and only warned.
    #[test]
    fn an_envelope_variable_is_refused_where_nothing_resolves_one() {
        let notify = notified("$subject");
        let err = validate(
            Some(&notify),
            Vocabulary::item("mailbox"),
            "imap.hooks.on-message-remove",
        )
        .expect_err("an envelope name is refused");
        let err = format!("{err:#}");

        assert!(err.contains("on-message-remove.notify"), "got {err}");
        assert!(err.contains("`subject`"), "got {err}");
        assert!(err.contains("$id, $collection, $mailbox"), "got {err}");
    }

    #[test]
    fn the_variables_an_event_carries_are_accepted() {
        let notify = notified("$subject from $sender in $mailbox");
        validate(
            Some(&notify),
            Vocabulary::resolved("mailbox"),
            "imap.hooks.on-message-add",
        )
        .expect("an arrival resolves an envelope");

        let notify = notified("$flag on $id");
        validate(
            Some(&notify),
            Vocabulary::flag("mailbox"),
            "imap.hooks.on-flag-add",
        )
        .expect("a flag hook has its flag");

        let notify = notified("$flag");
        validate(
            Some(&notify),
            Vocabulary::item("calendar"),
            "caldav.hooks.on-event-add",
        )
        .expect_err("an item hook has no flag");
    }

    /// A default stands in for an empty value, never for a name the
    /// hook does not have, so a misspelt name is still caught.
    #[test]
    fn a_default_does_not_excuse_an_unknown_name() {
        let notify = notified("${subject:-no subject}");
        validate(
            Some(&notify),
            Vocabulary::item("addressbook"),
            "carddav.hooks.on-card-remove",
        )
        .expect_err("a card removal has no subject");

        let notify = notified("${subject:-no subject}");
        validate(
            Some(&notify),
            Vocabulary::resolved("mailbox"),
            "imap.hooks.on-message-add",
        )
        .expect("an arrival has a subject");
    }

    /// The other half: a name the hook may use, absent from this one
    /// item, leaves a gap or its default rather than taking the
    /// notification down.
    #[cfg(feature = "notify")]
    #[test]
    fn an_absent_variable_expands_to_nothing_or_its_default() {
        use crate::event::ItemSummary;

        let mailbox = || HookCollection {
            name: "mailbox",
            value: "INBOX",
        };
        let template = NotificationTemplate::new("$subject from $sender", "${senderName:-?}")
            .expect("build the template");

        let vars = item_vars("42", mailbox(), None);
        let notification = template
            .render(|name| vars.get(name).cloned())
            .expect("render");
        assert_eq!(" from ", notification.summary);
        assert_eq!("?", notification.body);

        let summary = ItemSummary {
            from_name: Some(String::from("Alice")),
            from_addr: Some(String::from("alice@example.org")),
            ..Default::default()
        };
        let vars = item_vars("42", mailbox(), Some(&summary));
        let notification = template
            .render(|name| vars.get(name).cloned())
            .expect("render");
        let sender = if cfg!(all(unix, not(target_os = "macos"))) {
            " from Alice &lt;alice@example.org&gt;"
        } else {
            " from Alice <alice@example.org>"
        };
        assert_eq!(sender, notification.summary);
        assert_eq!("Alice", notification.body);
    }

    /// One hook runner reads every domain: `$collection` is the value
    /// the account configured, whatever its backend calls it.
    #[test]
    fn every_hook_names_its_collection_under_one_name() {
        let calendar = HookCollection {
            name: "calendar",
            value: "work",
        };
        let vars = item_vars("/cal/alice/work/a.ics", calendar, None);

        assert_eq!("work", vars["collection"]);
        assert_eq!("work", vars["calendar"]);
        assert_eq!("/cal/alice/work/a.ics", vars["id"]);
        assert!(!vars.contains_key("mailbox"));

        let notify = notified("$collection");
        validate(
            Some(&notify),
            Vocabulary::item("addressbook"),
            "gpeople.hooks.on-card-add",
        )
        .expect("every hook has its collection");
    }

    #[cfg(alarm)]
    #[test]
    fn an_alarm_time_reads_in_rfc_3339_with_its_offset() {
        let zone = TimeZone::get("Europe/Paris").expect("a bundled zone");
        let instant = "2026-11-05T07:45:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_second();

        assert_eq!("2026-11-05T08:45:00+01:00", rfc3339(instant, &zone));
    }

    /// The notification of an `AUDIO` alarm asks for the freedesktop alarm
    /// sound, that of a `DISPLAY` one for none.
    #[cfg(alarm)]
    #[test]
    fn an_audio_alarm_notification_asks_for_the_alarm_sound() {
        use crate::alarm::AlarmKind;

        let firing = |action| AlarmFiring {
            id: String::from("/cal/work/standup.ics"),
            etag: None,
            uid: String::from("standup"),
            kind: AlarmKind::Event,
            summary: None,
            alarm: 0,
            alarm_uid: None,
            over: None,
            occurrence: None,
            repeat: 0,
            action,
            trigger: 0,
            at: None,
        };
        let template = notified("$uid");
        let vars = BTreeMap::from([("uid", String::from("standup"))]);

        let audio = alarm_sound(&firing(AlarmAction::Audio));
        let audio = notification(&template, &vars, audio).unwrap();
        assert_eq!(Some("alarm-clock-elapsed"), audio.sound_name.as_deref());

        let display = alarm_sound(&firing(AlarmAction::Display));
        let display = notification(&template, &vars, display).unwrap();
        assert_eq!(None, display.sound_name);
    }

    #[cfg(alarm)]
    #[test]
    fn an_alarm_hook_templates_against_its_firing() {
        let alarm = Vocabulary::alarm("calendar");
        let hook = "caldav.hooks.on-alarm-trigger";

        validate(
            Some(&notified("$summary at $at ($kind, $action)")),
            alarm,
            hook,
        )
        .expect("a firing has a summary, a time, a kind and an action");
        validate(Some(&notified("$subject")), alarm, hook).expect_err("an alarm has no subject");
        validate(
            Some(&notified("$summary")),
            Vocabulary::item("calendar"),
            "caldav.hooks.on-event-add",
        )
        .expect_err("an event addition has no summary");
    }

    #[cfg(all(alarm, unix))]
    #[test]
    fn an_alarm_command_reads_the_firing_in_its_environment() {
        use crate::alarm::{AlarmAction, AlarmKind};

        let dir = tempdir().unwrap();
        let out = dir.path().join("fired");
        let line = format!("printf '%s %s' \"$uid\" \"$trigger\" > '{}'", out.display());
        let hook = ItemHook {
            notify: None,
            command: Some(CommandConfig::Shell(line)),
            timeout: None,
        };

        let trigger = "2026-11-05T07:45:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_second();
        let firing = AlarmFiring {
            id: String::from("/cal/work/standup.ics"),
            etag: None,
            uid: String::from("standup"),
            kind: AlarmKind::Event,
            summary: None,
            alarm: 0,
            alarm_uid: None,
            over: None,
            occurrence: None,
            repeat: 0,
            action: AlarmAction::Display,
            trigger,
            at: None,
        };
        let collection = HookCollection {
            name: "calendar",
            value: "work",
        };

        let job = run_alarm(&hook, collection, &firing).command.unwrap();
        let commands = command::HookCommands::start().unwrap();
        commands.submit(String::from("alarm"), job, |err| panic!("{err:#}"));

        for _ in 0..50 {
            if out.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }

        let fired = fs::read_to_string(&out).expect("the command ran");
        let (uid, at) = fired.split_once(' ').expect("two words");
        assert_eq!("standup", uid);
        assert_eq!(trigger, at.parse::<Timestamp>().unwrap().as_second());
    }

    #[cfg(birthday)]
    #[test]
    fn a_birthday_hook_templates_against_its_date() {
        let birthday = Vocabulary::birthday("addressbook");
        let hook = "carddav.hooks.on-birthday-trigger";

        validate(
            Some(&notified(
                "$name turns $age: $kind $date, $late late ($uid)",
            )),
            birthday,
            hook,
        )
        .expect("a date has a name, an age, a kind, a date, its days late and a uid");
        validate(Some(&notified("$summary")), birthday, hook).expect_err("a date has no summary");
        validate(
            Some(&notified("$age")),
            Vocabulary::item("addressbook"),
            "carddav.hooks.on-card-add",
        )
        .expect_err("a card addition has no age");
    }

    #[cfg(all(birthday, unix))]
    #[test]
    fn a_birthday_command_reads_the_date_in_its_environment() {
        use jiff::civil::Time;

        use crate::birthday::BirthdayKind;

        let dir = tempdir().unwrap();
        let out = dir.path().join("fired");
        let line = format!(
            "printf '%s|%s|%s|%s|%s|%s|%s' \"$name\" \"$kind\" \"$date\" \"$age\" \"$late\" \"$uid\" \"$addressbook\" > '{}'",
            out.display()
        );
        let hook = BirthdayHook {
            notify: None,
            command: Some(CommandConfig::Shell(line)),
            timeout: None,
            at: Time::constant(9, 0, 0, 0),
            days_before: 0,
            late_days: 2,
        };

        let firing = BirthdayFiring {
            id: String::from("/books/jane.vcf"),
            uid: String::from("jane"),
            name: Some(String::from("Jane Doe")),
            kind: BirthdayKind::Birthday,
            date: String::from("1990-11-27"),
            age: Some(36),
            day: Date::constant(2026, 11, 27),
            trigger: 0,
            deadline: 0,
        };
        let collection = HookCollection {
            name: "addressbook",
            value: "default",
        };
        let today = Date::constant(2026, 11, 28);

        let job = run_birthday(&hook, collection, &firing, today)
            .command
            .unwrap();
        let commands = command::HookCommands::start().unwrap();
        commands.submit(String::from("birthday"), job, |err| panic!("{err:#}"));

        for _ in 0..50 {
            if out.exists() && !fs::read_to_string(&out).unwrap().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }

        let fired = fs::read_to_string(&out).expect("the command ran");
        assert_eq!("Jane Doe|birthday|1990-11-27|36|1|jane|default", fired);
    }
}
