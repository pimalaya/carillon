//! Live tests against JMAP: a local Stalwart for the three domains, and
//! Fastmail for mail. Ignored by default.
//!
//! Each watches throwaway collections and checks every hook a change to
//! them should fire (see the `live` module). Every change is made through
//! plain JMAP method calls, io-jmap writing no calendar event. Everything
//! a run creates is named `carillon-live-<millis>` and deleted however
//! the run ends.
//!
//! The Stalwart tests run against the instance tests/stalwart.sh
//! provisions on port 8082:
//!
//! ```sh
//! ./tests/stalwart.sh
//! cargo test --test jmap stalwart -- --ignored --test-threads=1
//! ```
//!
//! The Fastmail test takes an API token with the mail scope:
//!
//! ```sh
//! FASTMAIL_API_TOKEN=… cargo test --test jmap fastmail -- --ignored
//! ```

#![cfg(feature = "jmap")]

use std::env;

use base64::{Engine, prelude::BASE64_STANDARD};
use io_jmap::{
    client::{JmapClientState, JmapRun},
    rfc8620::request::JmapRequest,
};
use serde_json::{Value, from_str, json};
use url::Url;

use crate::live::*;

/// The session endpoint tests/stalwart.sh exposes.
const STALWART_SERVER: &str = "http://localhost:8082/jmap/session";
/// The user tests/stalwart.sh provisions.
const STALWART_USER: &str = "test@pimalaya.org";
/// Its password, which Stalwart's strength check accepts.
const STALWART_PASSWORD: &str = "P!malaya-test-2026";
/// Fastmail's session endpoint.
const FASTMAIL_SERVER: &str = "https://api.fastmail.com/jmap/session";

/// The capabilities a call of the tests declares, where the server
/// advertises them.
const USING: &[&str] = &[
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:contacts",
    "urn:ietf:params:jmap:calendars",
];

/// A JMAP session the test makes its changes through.
struct Jmap {
    client: Live<JmapClientState>,
    account: String,
}

impl Jmap {
    /// Opens a session on `server` with the `Authorization` value `auth`.
    fn open(server: &str, auth: &str) -> Self {
        let url = Url::parse(server).unwrap();
        let mut client = Live {
            app: app(),
            session: JmapClientState::new(auth.to_string().into()),
        };
        let account = client
            .app
            .jmap_session_get(&mut client.session, &url)
            .expect("read the session")
            .primary_account_id_for("urn:ietf:params:jmap:mail");

        Self { client, account }
    }

    /// The address the session belongs to.
    fn username(&self) -> String {
        self.client
            .session
            .session
            .as_ref()
            .unwrap()
            .username
            .clone()
    }

    /// The capabilities of [`USING`] the server advertises, a server
    /// refusing a request that declares one it lacks.
    fn using(&self) -> Vec<String> {
        let advertised = &self.client.session.session.as_ref().unwrap().capabilities;

        USING
            .iter()
            .filter(|using| advertised.contains_key(**using))
            .map(|using| using.to_string())
            .collect()
    }

    /// Runs one `<Type>/set` and hands back its response.
    fn set(&mut self, method: &str, mut args: Value) -> Value {
        args["accountId"] = json!(self.account);

        let request = JmapRequest {
            using: self.using(),
            method_calls: vec![(method.to_string(), args, String::from("0"))],
            created_ids: None,
        };
        let Live { app, session } = &mut self.client;
        let response = app.jmap_raw(session, request).expect("send the call");
        let (name, response, _) = response.method_responses.into_iter().next().unwrap();
        assert_eq!(method, name, "{method} failed: {response}");

        let response: Value = from_str(response.get()).expect("decode the response");

        for refused in ["notCreated", "notUpdated", "notDestroyed"] {
            let refused = &response[refused];
            assert!(
                refused.is_null() || refused.as_object().is_some_and(|o| o.is_empty()),
                "{method} refused: {refused}",
            );
        }

        response
    }

    /// Creates one object through `<Type>/set` and hands back its id.
    fn create(&mut self, method: &str, object: Value) -> String {
        let response = self.set(method, json!({ "create": { "new": object } }));
        response["created"]["new"]["id"]
            .as_str()
            .expect("the created object has an id")
            .to_string()
    }

    /// Patches one object through `<Type>/set`.
    fn update(&mut self, method: &str, id: &str, patch: Value) {
        self.set(method, json!({ "update": { id: patch } }));
    }

    /// Destroys one object through `<Type>/set`, with `extra` arguments.
    fn destroy(&mut self, method: &str, id: &str, extra: Value) {
        let mut args = json!({ "destroy": [id] });
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.set(method, args);
    }
}

/// The `Authorization` value of the Stalwart test user.
fn stalwart_auth() -> String {
    let credentials = format!("{STALWART_USER}:{STALWART_PASSWORD}");
    format!("Basic {}", BASE64_STANDARD.encode(credentials))
}

/// The `jmap` lines of a Stalwart account, its password read from the
/// environment.
fn stalwart_block(collections: &str) -> String {
    format!(
        "jmap.server = \"{STALWART_SERVER}\"\n\
         jmap.auth.basic.username = \"{STALWART_USER}\"\n\
         jmap.auth.basic.password.command = \"printenv CARILLON_LIVE_TOKEN\"\n\
         {collections}",
    )
}

/// A plain-text message from and to `to`, under `mailbox`, whose subject
/// is `tag`.
fn email(mailbox: &str, to: &str, tag: &str) -> Value {
    json!({
        "mailboxIds": { mailbox: true },
        "from": [{ "email": to }],
        "to": [{ "email": to }],
        "subject": tag,
        "bodyValues": { "1": { "value": "Sent by the carillon live tests." } },
        "textBody": [{ "partId": "1", "type": "text/plain" }],
    })
}

/// A message arrives with its envelope, two keywords are reported as the
/// shared flags, and its destruction leaves.
fn mail_fires_its_hooks(jmap: &mut Jmap, watcher: &Watcher, mailbox: &str, tag: &str) {
    let to = jmap.username();
    let message = jmap.create("Email/set", email(mailbox, &to, tag));

    let line = watcher.wait_for("on-message-add", "the arrival fires");
    assert!(line.contains(tag), "with its subject: {line}");

    let patch = json!({ "keywords/$seen": true, "keywords/$flagged": true });
    jmap.update("Email/set", &message, patch);

    let first = watcher.wait_for("on-flag-add", "a flag fires");
    let second = watcher.wait_for("on-flag-add", "the other flag fires");
    let both = format!("{first}\n{second}");
    assert!(both.contains("Seen"), "$seen is Seen: {both}");
    assert!(both.contains("Flagged"), "$flagged is Flagged: {both}");

    jmap.destroy("Email/set", &message, json!({}));
    watcher.wait_for("on-message-remove", "the removal fires");
}

/// The mail hooks the mail tests arm.
const MAIL_HOOKS: &[&str] = &["on-message-add", "on-flag-add", "on-message-remove"];

/// One account watching a mailbox, an addressbook and a calendar at once,
/// polled over one connection, fires the hooks of all three domains.
#[test]
#[ignore = "live: needs tests/stalwart.sh"]
fn stalwart_mail_contacts_and_calendar_fire_their_hooks() {
    let tag = tag();
    let mut jmap = Jmap::open(STALWART_SERVER, &stalwart_auth());
    let mailbox = jmap.create("Mailbox/set", json!({ "name": tag }));
    let book = jmap.create("AddressBook/set", json!({ "name": tag }));
    let calendar = jmap.create("Calendar/set", json!({ "name": tag }));

    with_cleanup(
        || {
            let collections = format!(
                "jmap.mailbox = \"{tag}\"\n\
                 jmap.addressbook = \"{book}\"\n\
                 jmap.calendar = \"{calendar}\"\n\
                 jmap.watch.poll.interval = 3",
            );
            let hooks = [
                MAIL_HOOKS,
                &["on-card-add", "on-card-change", "on-card-remove"],
                &["on-event-add", "on-event-change", "on-event-remove"],
            ]
            .concat();
            let watcher = Watcher::start_with(
                "jmap",
                &stalwart_block(&collections),
                &hooks,
                STALWART_PASSWORD,
            );

            mail_fires_its_hooks(&mut jmap, &watcher, &mailbox, &tag);

            let card = json!({
                "@type": "Card",
                "version": "1.0",
                "addressBookIds": { &book: true },
                "name": { "full": tag },
            });
            let card = jmap.create("ContactCard/set", card);
            watcher.wait_for("on-card-add", "the card arrival fires");

            let edited = json!({ "name": { "full": format!("{tag} edited") } });
            jmap.update("ContactCard/set", &card, edited);
            watcher.wait_for("on-card-change", "the card edit fires");

            jmap.destroy("ContactCard/set", &card, json!({}));
            watcher.wait_for("on-card-remove", "the card removal fires");

            let event = json!({
                "@type": "Event",
                "calendarIds": { &calendar: true },
                "title": tag,
                "start": "2028-11-10T09:00:00",
                "timeZone": "Etc/UTC",
                "duration": "PT1H",
            });
            let event = jmap.create("CalendarEvent/set", event);
            watcher.wait_for("on-event-add", "the event arrival fires");

            let edited = json!({ "title": format!("{tag} edited") });
            jmap.update("CalendarEvent/set", &event, edited);
            watcher.wait_for("on-event-change", "the event edit fires");

            jmap.destroy("CalendarEvent/set", &event, json!({}));
            watcher.wait_for("on-event-remove", "the event removal fires");
        },
        || {
            let mut jmap = Jmap::open(STALWART_SERVER, &stalwart_auth());
            let remove_mail = json!({ "onDestroyRemoveEmails": true });
            jmap.destroy("Mailbox/set", &mailbox, remove_mail);
            let remove_cards = json!({ "onDestroyRemoveContents": true });
            jmap.destroy("AddressBook/set", &book, remove_cards);
            let remove_events = json!({ "onDestroyRemoveEvents": true });
            jmap.destroy("Calendar/set", &calendar, remove_events);
        },
    );
}

/// A mailbox watched over the held event stream, the default method,
/// fires its hooks as the server pushes.
#[test]
#[ignore = "live: needs tests/stalwart.sh"]
fn stalwart_mail_is_pushed() {
    let tag = tag();
    let mut jmap = Jmap::open(STALWART_SERVER, &stalwart_auth());
    let mailbox = jmap.create("Mailbox/set", json!({ "name": tag }));

    with_cleanup(
        || {
            let block = stalwart_block(&format!("jmap.mailbox = \"{tag}\""));
            let watcher = Watcher::start_with("jmap", &block, MAIL_HOOKS, STALWART_PASSWORD);
            mail_fires_its_hooks(&mut jmap, &watcher, &mailbox, &tag);
        },
        || {
            let mut jmap = Jmap::open(STALWART_SERVER, &stalwart_auth());
            let remove_mail = json!({ "onDestroyRemoveEmails": true });
            jmap.destroy("Mailbox/set", &mailbox, remove_mail);
        },
    );
}

/// A Fastmail mailbox watched over the held event stream fires its hooks
/// as Fastmail pushes.
#[test]
#[ignore = "live: needs a Fastmail API token"]
fn fastmail_mail_is_pushed() {
    // NOTE: a GitHub secret the repository cannot see reaches the job as
    // an empty variable, which would only surface as a 401.
    let token = env::var("FASTMAIL_API_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
        .expect("set FASTMAIL_API_TOKEN, a Fastmail API token with the mail scope");
    let auth = format!("Bearer {token}");
    let tag = tag();
    let mut jmap = Jmap::open(FASTMAIL_SERVER, &auth);
    let mailbox = jmap.create("Mailbox/set", json!({ "name": tag }));

    with_cleanup(
        || {
            let block = format!(
                "jmap.server = \"{FASTMAIL_SERVER}\"\n\
                 jmap.auth.bearer.token.command = \"printenv CARILLON_LIVE_TOKEN\"\n\
                 jmap.mailbox = \"{tag}\"",
            );
            let watcher = Watcher::start_with("jmap", &block, MAIL_HOOKS, &token);
            mail_fires_its_hooks(&mut jmap, &watcher, &mailbox, &tag);
        },
        || {
            let mut jmap = Jmap::open(FASTMAIL_SERVER, &auth);
            let remove_mail = json!({ "onDestroyRemoveEmails": true });
            jmap.destroy("Mailbox/set", &mailbox, remove_mail);
        },
    );
}

/// What the live tests run carillon with: a [`Watcher`], one `carillon
/// watch` running in the background on a throwaway collection, its hooks
/// appending to a file the test reads. Each live suite holds its own
/// copy: test binaries share no helper.
mod live {
    use std::{
        cell::Cell,
        fs::{self, File},
        panic::{self, AssertUnwindSafe},
        process::{Child, Command, Stdio},
        sync::{Arc, LazyLock},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use io_free::app;
    use io_net_std::view::NetView;
    use tempfile::{TempDir, tempdir};

    /// The account name every watcher's configuration declares.
    const ACCOUNT: &str = "live";

    /// The environment variable the configured token command prints.
    const TOKEN_VAR: &str = "CARILLON_LIVE_TOKEN";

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
        /// Starts a watch on an account holding one `backend` block, made of
        /// `block` and one hook per name in `hooks`, and waits until it prints
        /// what it watches, its collections then all read: what changes from
        /// there is news.
        ///
        /// `secret` is what `printenv CARILLON_LIVE_TOKEN` prints, for the
        /// block's credential command to read. Each hook appends a line naming
        /// itself, the item id, and the subject and flag where its event
        /// carries them.
        pub fn start_with(backend: &str, block: &str, hooks: &[&str], secret: &str) -> Self {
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
            let printed = File::create(dir.path().join("printed")).unwrap();

            let child = Command::new(env!("CARGO_BIN_EXE_carillon"))
                .arg("-c")
                .arg(dir.path().join("config.toml"))
                .arg("--log-file")
                .arg(dir.path().join("log"))
                .args(["-a", ACCOUNT, "-b", backend, "watch"])
                .env("RUST_LOG", "carillon=debug")
                .env(TOKEN_VAR, secret)
                .stdin(Stdio::null())
                .stdout(printed)
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn carillon");

            let watcher = Self {
                dir,
                child,
                seen: Cell::new(0),
            };

            let armed = format!(" over {backend}, ");
            watcher.until("the watch reads its collections", || {
                watcher.printed().lines().any(|line| line.contains(&armed))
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

        /// What the watch printed so far.
        fn printed(&self) -> String {
            fs::read_to_string(self.dir.path().join("printed")).unwrap_or_default()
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
}
