//! Live tests against Google: Gmail, Calendar and People, on the
//! Pimalaya Workspace user. Ignored by default.
//!
//! Each watches one label, calendar or contact group and checks every hook
//! a change to it should fire (see tests/common). Every label, message,
//! contact group, contact and event a run creates is named
//! `carillon-live-<millis>` and deleted however the run ends. The calendar
//! is long-lived, `pimalaya-live-carillon-hooks`, created when absent and
//! never deleted, since Google caps the calendars a user may create a day.
//! Run with a service account key holding domain-wide delegation for the
//! scopes below:
//!
//! ```sh
//! GOOGLE_SERVICE_ACCOUNT_KEY_FILE=key.json \
//! cargo test --test google -- --ignored --test-threads=1
//! ```

#![cfg(any(feature = "gmail", feature = "gcal", feature = "gpeople"))]

mod common;

#[cfg(any(feature = "gmail", feature = "gpeople"))]
use std::slice;

#[cfg(feature = "gcal")]
use io_gcal::v3::{
    client::{GcalRun, GcalSession},
    rest::{
        calendars::GcalCalendar,
        events::{GcalEvent, GcalEventDateTime},
    },
};
#[cfg(feature = "gmail")]
use io_gmail::v1::{
    client::{GmailRun, GmailSession},
    rest::{
        labels::GmailLabel,
        messages::{
            GmailInternalDateSource, GmailMessage, encode_raw, list::GmailMessageListParams,
        },
    },
};
#[cfg(feature = "gpeople")]
use io_gpeople::v1::{
    client::{GpeopleRun, GpeopleSession},
    rest::{
        contact_groups::GpeopleContactGroup,
        people::{GpeopleName, GpeoplePerson, GpeoplePersonField},
    },
};

use crate::common::*;

#[cfg(feature = "gmail")]
const GMAIL_SCOPES: &[&str] = &["https://mail.google.com/"];
/// The events and the calendar list the gcal source reads, plus the
/// calendar the test creates when absent. The delegation
/// refuses the full `calendar` scope, and one refused scope fails the
/// whole token request.
#[cfg(feature = "gcal")]
const CALENDAR_SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/calendar.events",
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
    "https://www.googleapis.com/auth/calendar.calendars",
];
#[cfg(feature = "gpeople")]
const CONTACTS_SCOPES: &[&str] = &["https://www.googleapis.com/auth/contacts"];

/// A message filed under the watched label arrives with its envelope, its
/// labels are reported as the shared flags, and losing the label leaves.
#[test]
#[ignore = "live: needs a Google service account key"]
#[cfg(feature = "gmail")]
fn a_gmail_label_fires_its_hooks() {
    let token = google_token(GMAIL_SCOPES);
    let connect = || {
        let bearer = format!("Bearer {token}").into();
        Live {
            app: app(),
            session: GmailSession::new(bearer),
        }
    };
    let tag = tag();
    let mut client = connect();
    let label = client
        .app
        .gmail_label_create(
            &mut client.session,
            &GmailLabel {
                name: tag.clone(),
                ..Default::default()
            },
        )
        .expect("create the label")
        .id;

    with_cleanup(
        || {
            let watcher = Watcher::start(
                "gmail",
                &format!("gmail.mailbox = \"{tag}\""),
                &["on-message-add", "on-flag-add", "on-message-remove"],
                &token,
            );

            let mut client = connect();
            let to = client
                .app
                .gmail_profile_get(&mut client.session)
                .expect("read the profile")
                .email_address;
            let inserted = GmailMessage {
                raw: Some(encode_raw(message(&tag, &to).as_bytes())),
                label_ids: vec![label.clone(), String::from("UNREAD")],
                ..Default::default()
            };
            let date = Some(GmailInternalDateSource::DateHeader);
            let inserted =
                client
                    .app
                    .gmail_message_insert(&mut client.session, &inserted, date, false);
            let message = inserted.expect("insert the message").id;

            let line = watcher.wait_for("on-message-add", "the arrival fires");
            assert!(line.contains(&tag), "with its subject: {line}");

            client
                .app
                .gmail_message_modify(
                    &mut client.session,
                    &message,
                    &[String::from("STARRED")],
                    &[String::from("UNREAD")],
                )
                .expect("read and star the message");

            let first = watcher.wait_for("on-flag-add", "a flag fires");
            let second = watcher.wait_for("on-flag-add", "the other flag fires");
            let both = format!("{first}\n{second}");
            assert!(both.contains("Seen"), "read is Seen: {both}");
            assert!(both.contains("Flagged"), "starred is Flagged: {both}");

            client
                .app
                .gmail_message_modify(&mut client.session, &message, &[], slice::from_ref(&label))
                .expect("take the label off");
            watcher.wait_for("on-message-remove", "losing the label fires");
        },
        || {
            // NOTE: an inserted message can be answered under an id that
            // is not its own, so the run's copies are found back by their
            // Message-ID.
            let query = format!("rfc822msgid:{tag}@pimalaya.org");
            let params = GmailMessageListParams {
                q: Some(&query),
                include_spam_trash: true,
                ..Default::default()
            };
            let mut client = connect();

            if let Ok(found) = client.app.gmail_message_list(&mut client.session, &params) {
                for message in found.messages {
                    if let Err(err) = client
                        .app
                        .gmail_message_delete(&mut client.session, &message.id)
                    {
                        eprintln!("WARNING: leftover message {}: {err:?}", message.id);
                    }
                }
            }

            if let Err(err) = client.app.gmail_label_delete(&mut client.session, &label) {
                eprintln!("WARNING: leftover label {tag}: {err:?}");
            }
        },
    );
}

/// An event created, edited and deleted in the watched calendar fires the
/// three event hooks.
#[test]
#[ignore = "live: needs a Google service account key"]
#[cfg(feature = "gcal")]
fn a_google_calendar_fires_its_hooks() {
    let token = google_token(CALENDAR_SCOPES);
    let connect = || {
        let bearer = format!("Bearer {token}").into();
        Live {
            app: app(),
            session: GcalSession::new(bearer),
        }
    };
    let tag = tag();
    let calendar = google_calendar(&mut connect(), "hooks");
    clear_google_calendar(&mut connect(), &calendar);

    with_cleanup(
        || {
            let watcher = Watcher::start(
                "gcal",
                &format!("gcal.calendar = \"{calendar}\""),
                &["on-event-add", "on-event-change", "on-event-remove"],
                &token,
            );

            let at = |hour: u32| {
                Some(GcalEventDateTime {
                    date_time: Some(format!("2028-11-10T{hour:02}:00:00Z")),
                    ..Default::default()
                })
            };

            let mut client = connect();
            let event = client
                .app
                .gcal_event_insert(
                    &mut client.session,
                    &calendar,
                    &GcalEvent {
                        summary: Some(tag.clone()),
                        start: at(9),
                        end: at(10),
                        ..Default::default()
                    },
                    &Default::default(),
                )
                .expect("create the event")
                .id
                .expect("the event has an id");
            watcher.wait_for("on-event-add", "the arrival fires");

            client
                .app
                .gcal_event_patch(
                    &mut client.session,
                    &calendar,
                    &event,
                    &GcalEvent {
                        summary: Some(format!("{tag} edited")),
                        ..Default::default()
                    },
                    &Default::default(),
                    None,
                )
                .expect("edit the event");
            watcher.wait_for("on-event-change", "the edit fires");

            client
                .app
                .gcal_event_delete(&mut client.session, &calendar, &event, None, None)
                .expect("delete the event");
            watcher.wait_for("on-event-remove", "the removal fires");
        },
        || clear_google_calendar(&mut connect(), &calendar),
    );
}

/// The id of the long-lived calendar `pimalaya-live-carillon-<purpose>`,
/// created when the calendar list holds none, never deleted.
#[cfg(feature = "gcal")]
fn google_calendar(client: &mut Live<GcalSession>, purpose: &str) -> String {
    use io_gcal::v3::rest::calendar_list::list::GcalCalendarListEntryListParams;

    let summary = format!("pimalaya-live-carillon-{purpose}");

    let mut page = None;
    loop {
        let params = GcalCalendarListEntryListParams {
            page_token: page.as_deref(),
            ..Default::default()
        };
        let list = client
            .app
            .gcal_calendar_list_entry_list(&mut client.session, &params)
            .expect("list the calendars");
        let found = list
            .items
            .into_iter()
            .find(|entry| entry.summary.as_deref() == Some(summary.as_str()));
        if let Some(id) = found.and_then(|entry| entry.id) {
            return id;
        }
        match list.next_page_token {
            Some(token) => page = Some(token),
            None => break,
        }
    }

    client
        .app
        .gcal_calendar_insert(
            &mut client.session,
            &GcalCalendar {
                summary: Some(summary),
                ..Default::default()
            },
        )
        .expect("create the calendar")
        .id
        .expect("the calendar has an id")
}

/// Deletes every event of the test's own `calendar`, the leftovers of an
/// earlier run at the start, the run's own at the end.
#[cfg(feature = "gcal")]
fn clear_google_calendar(client: &mut Live<GcalSession>, calendar: &str) {
    use io_gcal::v3::rest::events::{GcalSendUpdates, list::GcalEventListParams};

    let mut ids = Vec::new();
    let mut page = None;
    loop {
        let params = GcalEventListParams {
            page_token: page.as_deref(),
            ..Default::default()
        };
        let events = client
            .app
            .gcal_event_list(&mut client.session, calendar, &params)
            .expect("list the calendar's events");
        ids.extend(events.items.into_iter().filter_map(|event| event.id));
        match events.next_page_token {
            Some(token) => page = Some(token),
            None => break,
        }
    }

    for id in ids {
        let none = Some(GcalSendUpdates::None);
        if let Err(err) =
            client
                .app
                .gcal_event_delete(&mut client.session, calendar, &id, none, None)
        {
            eprintln!("WARNING: leftover event {id} in {calendar}: {err:?}");
        }
    }
}

/// A contact joining the watched group, edited, then leaving it fires the
/// three card hooks.
#[test]
#[ignore = "live: needs a Google service account key"]
#[cfg(feature = "gpeople")]
fn a_google_contact_group_fires_its_hooks() {
    let token = google_token(CONTACTS_SCOPES);
    let connect = || Live {
        app: app(),
        session: GpeopleSession::new(format!("Bearer {token}").into()),
    };
    let tag = tag();
    let mut client = connect();
    let group = client
        .app
        .gpeople_contact_group_create(
            &mut client.session,
            &GpeopleContactGroup {
                name: Some(tag.clone()),
                ..Default::default()
            },
            &[],
        )
        .expect("create the group")
        .resource_name;
    let person = client
        .app
        .gpeople_contact_create(
            &mut client.session,
            &GpeoplePerson {
                names: vec![GpeopleName {
                    given_name: Some(tag.clone()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            &[GpeoplePersonField::Names],
            &[],
        )
        .expect("create the contact")
        .resource_name;

    with_cleanup(
        || {
            let watcher = Watcher::start(
                "gpeople",
                &format!("gpeople.addressbook = \"{tag}\""),
                &["on-card-add", "on-card-change", "on-card-remove"],
                &token,
            );

            let mut client = connect();
            client
                .app
                .gpeople_contact_group_member_modify(
                    &mut client.session,
                    &group,
                    slice::from_ref(&person),
                    &[],
                )
                .expect("add the contact to the group");
            watcher.wait_for("on-card-add", "joining the group fires");

            // NOTE: an update must name the current etag, which joining
            // the group moved.
            let current = client
                .app
                .gpeople_person_get(
                    &mut client.session,
                    &person,
                    &[GpeoplePersonField::Names],
                    &[],
                )
                .expect("read the contact");
            let edited = GpeoplePerson {
                resource_name: person.clone(),
                etag: current.etag,
                names: vec![GpeopleName {
                    given_name: Some(tag.clone()),
                    family_name: Some(String::from("Edited")),
                    ..Default::default()
                }],
                ..Default::default()
            };
            client
                .app
                .gpeople_contact_update(
                    &mut client.session,
                    &edited,
                    &[GpeoplePersonField::Names],
                    &[GpeoplePersonField::Names],
                    &[],
                )
                .expect("edit the contact");
            watcher.wait_for("on-card-change", "the edit fires");

            client
                .app
                .gpeople_contact_group_member_modify(
                    &mut client.session,
                    &group,
                    &[],
                    slice::from_ref(&person),
                )
                .expect("take the contact out of the group");
            watcher.wait_for("on-card-remove", "leaving the group fires");
        },
        || {
            let mut client = connect();

            if let Err(err) = client
                .app
                .gpeople_contact_delete(&mut client.session, &person)
            {
                eprintln!("WARNING: leftover contact {person}: {err:?}");
            }

            if let Err(err) =
                client
                    .app
                    .gpeople_contact_group_delete(&mut client.session, &group, false)
            {
                eprintln!("WARNING: leftover group {tag}: {err:?}");
            }
        },
    );
}
