//! Live tests against Google: Gmail, Calendar and People, on the
//! Pimalaya Workspace user. Ignored by default.
//!
//! Each watches one label, calendar or contact group and checks every hook
//! a change to it should fire (see the `live` module). Every label, message,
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

use crate::live::*;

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

/// What the live tests run carillon with: a [`Watcher`], one `carillon
/// watch` running in the background on a throwaway collection, its hooks
/// appending to a file the test reads, and Google tokens minted from a
/// service account key with domain-wide delegation, inline in
/// `GOOGLE_SERVICE_ACCOUNT_KEY` or at the path
/// `GOOGLE_SERVICE_ACCOUNT_KEY_FILE`, acting as
/// `GOOGLE_SERVICE_ACCOUNT_SUBJECT` (`google@pimalaya.org` by default).
/// Each live suite holds its own copy: test binaries share no helper.
mod live {
    use std::{
        borrow::Cow,
        cell::Cell,
        env, fs,
        panic::{self, AssertUnwindSafe},
        path::PathBuf,
        process::{Child, Command, Stdio},
        sync::{Arc, LazyLock},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use io_free::app;
    use io_net_std::view::NetView;
    use io_oauth::{
        client::{Oauth20Run, Oauth20Session},
        rfc7523::{
            assertion::{Oauth20JwtBearerClaims, Oauth20JwtBearerKey},
            auth_grant::Oauth20JwtBearerGrantRequestParams,
        },
    };
    use secrecy::ExposeSecret;
    use serde::Deserialize;
    use serde_json::from_str;
    use tempfile::{TempDir, tempdir};
    use url::Url;

    /// The Pimalaya Workspace user the service account acts as by default.
    const GOOGLE_SUBJECT: &str = "google@pimalaya.org";

    /// The account name every watcher's configuration declares.
    const ACCOUNT: &str = "live";

    /// The environment variable the configured token command prints.
    const TOKEN_VAR: &str = "CARILLON_LIVE_TOKEN";

    /// Seconds between two polls of a watcher, short to keep a run short.
    const INTERVAL: u64 = 3;

    /// How long the baseline, or a change reaching its hook, may take: the
    /// providers acknowledge a write before every change feed shows it.
    const SETTLE: Duration = Duration::from_secs(120);

    /// The network settings the suites make their changes with: the default
    /// TLS and the system's proxy.
    static NET: LazyLock<Net> = LazyLock::new(|| Net(Arc::default()));

    /// What [`App::new`] takes: the shared network settings.
    struct Net(Arc<NetView>);

    impl AsRef<Arc<NetView>> for Net {
        fn as_ref(&self) -> &Arc<NetView> {
            &self.0
        }
    }

    app! {
        net: io_net_std;
        env: io_env_std;
        time: io_time_std;
    }

    /// An app the suites run the protocol crates' commands on.
    pub fn app() -> App<'static> {
        App::new(&*NET)
    }

    /// The app of a suite's own session beside the `session` its protocol
    /// crate's commands are lent.
    pub struct Live<S> {
        /// The app the commands run on.
        pub app: App<'static>,
        /// What the commands are lent.
        pub session: S,
    }

    /// A name no earlier run used, for every resource a run creates.
    pub fn tag() -> String {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();

        format!("carillon-live-{millis}")
    }

    /// One `carillon watch` on the live account, killed when dropped.
    pub struct Watcher {
        dir: TempDir,
        child: Child,
        /// How many hook lines the test has already consumed.
        seen: Cell<usize>,
    }

    impl Watcher {
        /// Starts a watch on one collection of a bearer-only backend polled
        /// every few seconds, its token read from the environment.
        pub fn start(backend: &str, block: &str, hooks: &[&str], token: &str) -> Self {
            let block = format!(
                "{backend}.auth.token.command = \"printenv {TOKEN_VAR}\"\n\
                 {backend}.watch.poll.interval = {INTERVAL}\n\
                 {block}",
            );

            Self::start_with(backend, &block, hooks, token, 1)
        }

        /// Starts a watch on an account holding one `backend` block, made of
        /// `block` and one hook per name in `hooks`, and waits until its
        /// `collections` are read: what changes from there is news.
        ///
        /// `secret` is what `printenv CARILLON_LIVE_TOKEN` prints, for the
        /// block's credential command to read. Each hook appends a line naming
        /// itself, the item id, and the subject and flag where its event
        /// carries them.
        pub fn start_with(
            backend: &str,
            block: &str,
            hooks: &[&str],
            secret: &str,
            collections: usize,
        ) -> Self {
            let dir = tempdir().unwrap();
            let events = dir.path().join("events");

            let hooks: String = hooks
                .iter()
                .map(|hook| {
                    format!(
                        "{backend}.hooks.{hook}.command = 'echo \"{hook} $id $subject $flag\" >> {}'\n",
                        events.display(),
                    )
                })
                .collect();
            let config = format!("[accounts.{ACCOUNT}]\n{block}\n{hooks}");
            fs::write(dir.path().join("config.toml"), config).unwrap();
            fs::write(&events, "").unwrap();

            let child = Command::new(env!("CARGO_BIN_EXE_carillon"))
                .arg("-c")
                .arg(dir.path().join("config.toml"))
                .arg("--log-file")
                .arg(dir.path().join("log"))
                .args(["-a", ACCOUNT, "-b", backend, "watch"])
                .env("RUST_LOG", "carillon=debug")
                .env(TOKEN_VAR, secret)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn carillon");

            let watcher = Self {
                dir,
                child,
                seen: Cell::new(0),
            };

            // NOTE: each backend logs `watching <backend> …` once it holds the
            // picture of a collection, the info line before it naming no
            // backend first.
            let armed = format!("watching {backend} ");
            watcher.until("the watch reads its collections", || {
                watcher.log().matches(&armed).count() >= collections
            });

            watcher
        }

        /// Waits for the next line `hook` appends, and hands it back.
        ///
        /// Lines are consumed in order, so a test waiting for an arrival,
        /// then a flag, then a removal reads each after the one before.
        pub fn wait_for(&self, hook: &str, what: &str) -> String {
            let prefix = format!("{hook} ");
            let mut found = None;

            self.until(what, || {
                let events = fs::read_to_string(self.dir.path().join("events")).unwrap();
                let lines: Vec<&str> = events.lines().collect();
                let next = lines
                    .iter()
                    .enumerate()
                    .skip(self.seen.get())
                    .find(|(_, line)| line.starts_with(&prefix));

                match next {
                    Some((index, line)) => {
                        self.seen.set(index + 1);
                        found = Some(line.to_string());
                        true
                    }
                    None => false,
                }
            });

            found.unwrap()
        }

        /// Polls `check` until it holds, failing with the watch's own log.
        fn until(&self, what: &str, mut check: impl FnMut() -> bool) {
            let deadline = Instant::now() + SETTLE;

            while !check() {
                if Instant::now() > deadline {
                    let events = fs::read_to_string(self.dir.path().join("events")).unwrap();
                    panic!(
                        "timed out waiting until {what}\n--- hooks ---\n{events}\n--- log ---\n{}",
                        self.log(),
                    );
                }

                thread::sleep(Duration::from_millis(500));
            }
        }

        /// The watch's log so far.
        fn log(&self) -> String {
            fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
        }
    }

    impl Drop for Watcher {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Runs `body`, then `cleanup` whichever way `body` went, and only then
    /// re-raises a panic `body` may have raised, so a failed run leaves
    /// nothing behind on the live account.
    pub fn with_cleanup(body: impl FnOnce(), cleanup: impl FnOnce()) {
        let outcome = panic::catch_unwind(AssertUnwindSafe(body));

        if panic::catch_unwind(AssertUnwindSafe(cleanup)).is_err() {
            eprintln!("WARNING: cleanup failed, the live account may hold leftovers");
        }

        if let Err(payload) = outcome {
            panic::resume_unwind(payload);
        }
    }

    /// The subset of a service account key the JWT bearer grant needs.
    #[derive(Deserialize)]
    struct ServiceAccountKey {
        client_email: String,
        private_key: String,
        #[serde(default = "default_token_uri")]
        token_uri: String,
    }

    fn default_token_uri() -> String {
        String::from("https://oauth2.googleapis.com/token")
    }

    /// A Google access token for `scopes`, traded for a JWT the service account
    /// signs on behalf of the delegated subject (RFC 7523 section 2.1).
    pub fn google_token(scopes: &[&str]) -> String {
        let key = match env::var("GOOGLE_SERVICE_ACCOUNT_KEY") {
            Ok(key) if !key.is_empty() => key,
            _ => {
                let path = env::var("GOOGLE_SERVICE_ACCOUNT_KEY_FILE").expect(
                    "set GOOGLE_SERVICE_ACCOUNT_KEY or GOOGLE_SERVICE_ACCOUNT_KEY_FILE to mint a token",
                );
                fs::read_to_string(PathBuf::from(path)).expect("read the service account key")
            }
        };
        let key: ServiceAccountKey = from_str(&key).expect("parse the service account key");
        let subject = env::var("GOOGLE_SERVICE_ACCOUNT_SUBJECT")
            .unwrap_or_else(|_| String::from(GOOGLE_SUBJECT));

        let signer = Oauth20JwtBearerKey::from_pkcs8_pem(&key.private_key)
            .expect("the service account key holds a PKCS#8 private key");
        let token_uri: Url = key.token_uri.parse().expect("the token URI is a URL");
        let mut session = Oauth20Session::new(token_uri, key.client_email.as_str());

        let claims = Oauth20JwtBearerClaims {
            iss: key.client_email.as_str().into(),
            sub: Some(subject.into()),
            scope: scopes
                .iter()
                .map(|scope| Cow::from((*scope).to_owned()))
                .collect(),
            ..Default::default()
        };
        let assertion = session
            .jwt_bearer_assertion_sign(&signer, claims, None, Duration::from_secs(600))
            .expect("sign the assertion");
        let params = Oauth20JwtBearerGrantRequestParams {
            assertion,
            scope: Default::default(),
        };

        match app()
            .oauth20_jwt_bearer_grant_request(&mut session, params)
            .expect("request the token")
        {
            Ok(granted) => granted.access_token.expose_secret().to_owned(),
            Err(err) => panic!("the token endpoint refused the assertion: {err:?}"),
        }
    }

    /// An RFC 5322 message to `to`, whose subject and `Message-ID` carry
    /// `tag`.
    #[cfg(feature = "gmail")]
    pub fn message(tag: &str, to: &str) -> String {
        format!(
            "From: Carillon <{to}>\r\n\
             To: {to}\r\n\
             Subject: {tag}\r\n\
             Date: Thu, 01 Jan 2026 00:00:00 +0000\r\n\
             Message-ID: <{tag}@pimalaya.org>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             \r\n\
             Sent by the carillon live tests.\r\n",
        )
    }
}
