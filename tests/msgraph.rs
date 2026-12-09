//! Live tests against Microsoft Graph: mail, contacts and calendars, on
//! the Pimalaya test mailbox. Ignored by default.
//!
//! Each watches one throwaway folder or calendar and checks every hook a
//! change to it should fire (see tests/common). Every resource a run
//! creates is named `carillon-live-<millis>` and deleted however the run
//! ends. Run with the app registration's client secret (the app needs
//! `Mail.ReadWrite`, `Contacts.ReadWrite` and `Calendars.ReadWrite`):
//!
//! ```sh
//! MSGRAPH_TENANT_ID=… MSGRAPH_CLIENT_ID=… MSGRAPH_CLIENT_SECRET=… \
//! cargo test --test msgraph -- --ignored --test-threads=1
//! ```

#![cfg(feature = "msgraph")]

mod common;

use io_msgraph::v1::{
    client::{MsgraphRun, MsgraphSession},
    field::MsgraphField,
    rest::users::{
        calendars::MsgraphCalendar,
        contact_folders::MsgraphContactFolder,
        contacts::MsgraphContact,
        events::{MsgraphDateTimeTimeZone, MsgraphEvent},
        mail_folders::MsgraphMailFolder,
        messages::{MsgraphFlagStatus, MsgraphFollowupFlag, MsgraphMessage},
    },
};

use crate::common::*;

/// Opens a Graph client on the test mailbox.
fn connect(token: &str) -> Live<MsgraphSession> {
    let mut session = MsgraphSession::new(format!("Bearer {token}").into());
    session.user_id = msgraph_user();

    Live {
        app: app(),
        session,
    }
}

/// The `msgraph` block watching `key` = `id` on the test mailbox.
fn block(key: &str, id: &str) -> String {
    format!(
        "msgraph.user-id = \"{}\"\nmsgraph.{key} = \"{id}\"",
        msgraph_user()
    )
}

/// A message filed in the watched folder arrives with its envelope, an
/// edit of the draft is reported, attachments included, its flags are
/// reported under the shared names, and its deletion leaves.
#[test]
#[ignore = "live: needs the app registration's client secret"]
fn a_graph_mail_folder_fires_its_hooks() {
    let token = msgraph_token();
    let tag = tag();
    let mut client = connect(&token);
    let folder = client
        .app
        .msgraph_mail_folder_create(
            &mut client.session,
            &MsgraphMailFolder {
                display_name: tag.clone(),
                ..Default::default()
            },
        )
        .expect("create the folder")
        .response
        .id;

    with_cleanup(
        || {
            let watcher = Watcher::start(
                "msgraph",
                &block("mailbox", &folder),
                &[
                    "on-message-add",
                    "on-message-change",
                    "on-flag-add",
                    "on-message-remove",
                ],
                &token,
            );

            let mut client = connect(&token);
            let message = client
                .app
                .msgraph_message_create_mime(
                    &mut client.session,
                    Some(&folder),
                    message(&tag, &msgraph_user()).as_bytes(),
                )
                .expect("file the message")
                .response
                .id;

            let line = watcher.wait_for("on-message-add", "the arrival fires");
            assert!(line.contains(&tag), "with its subject: {line}");

            let edit = MsgraphMessage {
                subject: Some(format!("{tag} edited")),
                ..Default::default()
            };
            client
                .app
                .msgraph_message_update(&mut client.session, &message, &edit)
                .expect("edit the draft");
            watcher.wait_for("on-message-change", "the edit fires");

            let attachment = client
                .app
                .msgraph_attachment_create(
                    &mut client.session,
                    &message,
                    "note.txt",
                    b"carillon",
                    Some("text/plain"),
                )
                .expect("attach a file to the draft")
                .response
                .id;
            watcher.wait_for("on-message-change", "the attachment fires");

            client
                .app
                .msgraph_attachment_delete(&mut client.session, &message, &attachment)
                .expect("detach the file");
            watcher.wait_for("on-message-change", "the detachment fires");

            // NOTE: a message filed through MIME is a draft, which Graph
            // may already count as read, so it is made unread first and
            // given a poll to be seen that way.
            let unread = MsgraphMessage {
                is_read: Some(false),
                ..Default::default()
            };
            client
                .app
                .msgraph_message_update(&mut client.session, &message, &unread)
                .expect("mark the message unread");
            watcher.settle();

            let patch = MsgraphMessage {
                is_read: Some(true),
                flag: Some(MsgraphFollowupFlag {
                    flag_status: Some(MsgraphFlagStatus::Flagged),
                }),
                ..Default::default()
            };
            client
                .app
                .msgraph_message_update(&mut client.session, &message, &patch)
                .expect("read and flag the message");

            let first = watcher.wait_for("on-flag-add", "a flag fires");
            let second = watcher.wait_for("on-flag-add", "the other flag fires");
            let both = format!("{first}\n{second}");
            assert!(both.contains("Seen"), "read is Seen: {both}");
            assert!(both.contains("Flagged"), "a follow-up is Flagged: {both}");

            client
                .app
                .msgraph_message_delete(&mut client.session, &message)
                .expect("delete the message");
            watcher.wait_for("on-message-remove", "the removal fires");
        },
        || {
            let mut client = connect(&token);
            if let Err(err) = client
                .app
                .msgraph_mail_folder_delete(&mut client.session, &folder)
            {
                eprintln!("WARNING: leftover folder {tag}: {err:?}");
            }
        },
    );
}

/// A contact created, edited and deleted in the watched folder fires the
/// three card hooks.
#[test]
#[ignore = "live: needs the app registration's client secret"]
fn a_graph_contact_folder_fires_its_hooks() {
    let token = msgraph_token();
    let tag = tag();
    let mut client = connect(&token);
    let folder = client
        .app
        .msgraph_contact_folder_create(
            &mut client.session,
            &MsgraphContactFolder {
                display_name: tag.clone(),
                ..Default::default()
            },
        )
        .expect("create the contact folder")
        .response
        .id;

    with_cleanup(
        || {
            let watcher = Watcher::start(
                "msgraph",
                &block("addressbook", &folder),
                &["on-card-add", "on-card-change", "on-card-remove"],
                &token,
            );

            let mut client = connect(&token);
            let contact = client
                .app
                .msgraph_contact_create(
                    &mut client.session,
                    Some(&folder),
                    &MsgraphContact {
                        given_name: MsgraphField::Set(tag.clone()),
                        ..Default::default()
                    },
                )
                .expect("create the contact")
                .response
                .id;
            watcher.wait_for("on-card-add", "the arrival fires");

            client
                .app
                .msgraph_contact_update(
                    &mut client.session,
                    &contact,
                    &MsgraphContact {
                        surname: MsgraphField::Set(String::from("Edited")),
                        ..Default::default()
                    },
                )
                .expect("edit the contact");
            watcher.wait_for("on-card-change", "the edit fires");

            client
                .app
                .msgraph_contact_delete(&mut client.session, &contact)
                .expect("delete the contact");
            watcher.wait_for("on-card-remove", "the removal fires");
        },
        || {
            let mut client = connect(&token);
            if let Err(err) = client
                .app
                .msgraph_contact_folder_delete(&mut client.session, &folder)
            {
                eprintln!("WARNING: leftover contact folder {tag}: {err:?}");
            }
        },
    );
}

/// An event created, edited and deleted in the watched calendar fires the
/// three event hooks, read through a listing rather than a windowed delta.
#[test]
#[ignore = "live: needs the app registration's client secret"]
fn a_graph_calendar_fires_its_hooks() {
    let token = msgraph_token();
    let tag = tag();
    let mut client = connect(&token);
    let calendar = client
        .app
        .msgraph_calendar_create(
            &mut client.session,
            &MsgraphCalendar {
                name: MsgraphField::Set(tag.clone()),
                ..Default::default()
            },
        )
        .expect("create the calendar")
        .response
        .id;

    with_cleanup(
        || {
            let watcher = Watcher::start(
                "msgraph",
                &block("calendar", &calendar),
                &["on-event-add", "on-event-change", "on-event-remove"],
                &token,
            );

            // NOTE: far ahead, which a windowed delta would not see.
            let at = |hour: u32| {
                MsgraphField::Set(MsgraphDateTimeTimeZone {
                    date_time: format!("2028-11-10T{hour:02}:00:00"),
                    time_zone: Some(String::from("UTC")),
                })
            };

            let mut client = connect(&token);
            let event = client
                .app
                .msgraph_event_create(
                    &mut client.session,
                    Some(&calendar),
                    &MsgraphEvent {
                        subject: MsgraphField::Set(tag.clone()),
                        start: at(9),
                        end: at(10),
                        ..Default::default()
                    },
                )
                .expect("create the event")
                .response
                .id;
            watcher.wait_for("on-event-add", "the arrival fires");

            client
                .app
                .msgraph_event_update(
                    &mut client.session,
                    &event,
                    &MsgraphEvent {
                        subject: MsgraphField::Set(format!("{tag} edited")),
                        ..Default::default()
                    },
                )
                .expect("edit the event");
            watcher.wait_for("on-event-change", "the edit fires");

            client
                .app
                .msgraph_event_delete(&mut client.session, &event)
                .expect("delete the event");
            watcher.wait_for("on-event-remove", "the removal fires");
        },
        || {
            let mut client = connect(&token);
            if let Err(err) = client
                .app
                .msgraph_calendar_delete(&mut client.session, &calendar)
            {
                eprintln!("WARNING: leftover calendar {tag}: {err:?}");
            }
        },
    );
}
