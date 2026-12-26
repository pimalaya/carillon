//! Live tests against Microsoft Graph: mail, contacts and calendars, on
//! the Pimalaya test mailbox. Ignored by default.
//!
//! Each watches one throwaway folder or calendar and checks every hook a
//! change to it should fire (see the `live` module). Every resource a run
//! creates is named `carillon-live-<millis>` and deleted however the run
//! ends. Run with the app registration's client secret (the app needs
//! `Mail.ReadWrite`, `Contacts.ReadWrite` and `Calendars.ReadWrite`):
//!
//! ```sh
//! MSGRAPH_TENANT_ID=… MSGRAPH_CLIENT_ID=… MSGRAPH_CLIENT_SECRET=… \
//! cargo test --test msgraph -- --ignored --test-threads=1
//! ```

#![cfg(feature = "msgraph")]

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

use crate::live::*;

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

/// What the live tests run carillon with: a [`Watcher`], one `carillon
/// watch` running in the background on a throwaway collection, its hooks
/// appending to a file the test reads, and app-only Microsoft tokens
/// minted from `MSGRAPH_TENANT_ID`, `MSGRAPH_CLIENT_ID` and
/// `MSGRAPH_CLIENT_SECRET`, acting on `MSGRAPH_USER_ID`
/// (`microsoft@pimalaya.onmicrosoft.com` by default). Each live suite
/// holds its own copy: test binaries share no helper.
mod live {
    use std::{
        borrow::Cow,
        cell::Cell,
        env, fs,
        panic::{self, AssertUnwindSafe},
        process::{Child, Command, Stdio},
        sync::{Arc, LazyLock},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use io_free::app;
    use io_net_std::view::NetView;
    use io_oauth::{
        client::{Oauth20Run, Oauth20Session},
        rfc6749::client_credentials::*,
    };
    use secrecy::{ExposeSecret, SecretString};
    use tempfile::{TempDir, tempdir};
    use url::Url;

    /// The Pimalaya test mailbox an app-only Graph token acts on by default.
    const MSGRAPH_USER: &str = "microsoft@pimalaya.onmicrosoft.com";

    /// The scope of an app-only Graph token: every permission the app holds.
    const MSGRAPH_SCOPE: &str = "https://graph.microsoft.com/.default";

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

        /// Lets a few polls run, so a change made just before is part of the
        /// watch's picture before the next one is made.
        pub fn settle(&self) {
            thread::sleep(Duration::from_secs(INTERVAL * 3));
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

    /// The mailbox an app-only Graph token acts on.
    pub fn msgraph_user() -> String {
        env::var("MSGRAPH_USER_ID").unwrap_or_else(|_| String::from(MSGRAPH_USER))
    }

    /// An app-only Graph token, traded for the app's client secret (RFC 6749
    /// section 4.4).
    pub fn msgraph_token() -> String {
        let var = |name: &str| {
            env::var(name).unwrap_or_else(|_| {
                panic!(
                    "set MSGRAPH_TENANT_ID, MSGRAPH_CLIENT_ID and MSGRAPH_CLIENT_SECRET \
                     to mint a token ({name} is missing)"
                )
            })
        };
        let tenant = var("MSGRAPH_TENANT_ID");
        let client_id = var("MSGRAPH_CLIENT_ID");

        let token_uri: Url =
            format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token")
                .parse()
                .expect("the token URI is a URL");
        let mut session = Oauth20Session::new(token_uri, client_id.as_str());
        session.client_secret = Some(SecretString::from(var("MSGRAPH_CLIENT_SECRET")));

        let params = Oauth20ClientCredentialsRequestParams {
            scope: [Cow::from(MSGRAPH_SCOPE)].into_iter().collect(),
        };

        match app()
            .oauth20_client_credentials_request(&mut session, params)
            .expect("request the token")
        {
            Ok(granted) => granted.access_token.expose_secret().to_owned(),
            Err(err) => panic!("the token endpoint refused the client: {err:?}"),
        }
    }

    /// An RFC 5322 message to `to`, whose subject and `Message-ID` carry
    /// `tag`.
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
