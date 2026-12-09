//! # IMAP
//!
//! The IMAP backend: session opening, the mailbox watch, and the envelope
//! resolution a hook may ask for.
//!
//! The watch is io-imap's `imap_mailbox_watch`, which holds IDLE and
//! reports UID-keyed deltas, named by the server under QRESYNC and diffed
//! locally without it. This module runs it on an [`App`] of its own
//! ([`ImapHost`]) on the account's thread, translating each delta as the
//! app's watch module hands it over, so carillon owns no watcher. What a
//! watch knew when its connection was lost is handed to the next one,
//! which reports what moved meanwhile.
//!
//! A delta names a UID, never a subject, so [`Resolver`] reads the
//! envelope on a second connection, an app of its own.

use std::{
    collections::BTreeSet,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow};
use io_free::run::Run;
use io_imap::{
    client::{ImapRun, ImapSession, ImapWatchRun, error::ImapClientError},
    rfc3501::fetch::{ImapMessageFetchOptions, imap_message_fetch_first},
    session::{ImapSessionOpenOptions, ImapSessionTransport, default_alpn, default_port},
    types::{
        core::NString,
        envelope::Address,
        fetch::{MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName},
        flag::Flag,
        mailbox::Mailbox,
        response::{Capability, Code},
    },
    watch::{
        ImapMailboxWatchEvent, ImapMailboxWatchOptions, ImapMailboxWatchState,
        ImapMailboxWatchYield,
    },
};
use io_sasl::mechanism::Sasl;
use log::{debug, trace};
use mime::codec::rfc2047;
use pimalaya_config::secret::SecretResolver;
use url::Url;

use crate::{
    app::{self, App, AppView, net::SILENCE},
    config::imap::{ImapConfig, resolve_auto_id_params},
    error::ErrorCode,
    event::{ItemSummary, WatchDomain, WatchEvent},
};

/// How long a polling watch waits between two re-reads, unless the
/// config says otherwise.
const POLL_INTERVAL: Duration = Duration::from_secs(60);

/// One IMAP session: the app its commands run on, and the session they
/// address.
pub struct ImapHost<'a> {
    app: App<'a>,
    session: ImapSession,
}

/// The view an IMAP session opens a connection with: the backend's TLS
/// and proxy, the proxy password resolved through `resolver`, each
/// read looking at `shutdown` and waiting [`SILENCE`] at most.
fn view(
    config: &ImapConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<AppView> {
    let proxy = config.proxy.as_ref();
    AppView::new(&config.tls, proxy, resolver, shutdown, Some(SILENCE))
}

/// Opens a session and drops it, which is what `account check` needs.
///
/// The credential is resolved through `resolver`, so a caller opening
/// several backends of one account spawns each distinct credential
/// command once.
pub fn probe(config: &ImapConfig, resolver: &mut SecretResolver) -> Result<()> {
    connect(config, resolver, &Arc::default())?;
    Ok(())
}

/// Opens an authenticated session on an app of its own, its reads looking
/// at `shutdown`, with the capabilities the handshake reported.
///
/// Every protocol decision (transport from the scheme, STARTTLS ordering,
/// the `ID` quirk, the SASL-IR policy) belongs to io-imap's session
/// coroutine; this only resolves the config into its inputs, the
/// credential, then the proxy password, through `resolver`.
fn connect<'a>(
    config: &ImapConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<(ImapHost<'a>, Vec<Capability<'static>>)> {
    let alpn = config.alpn.clone().unwrap_or_else(default_alpn);

    let server = parse_server(&config.server)?;
    let sasl: Option<Sasl> = config
        .sasl
        .clone()
        .map(|sasl| {
            let host = server
                .host_str()
                .ok_or_else(|| anyhow!("Cannot derive host from IMAP server `{server}`"))?;
            let port = server.port().unwrap_or(default_port(server.scheme()));
            sasl.try_into_sasl(host, port, |secret| {
                Ok(app::boot().run(|io| resolver.resolve(io, secret))?)
            })
        })
        .transpose()?;
    let mut app = App::from_view(view(config, resolver, shutdown)?);

    let opts = ImapSessionOpenOptions {
        starttls: config.starttls,
        auto_id: resolve_auto_id_params(&config.id)?,
        sasl_ir: config.sasl_ir,
        alpn,
        ..Default::default()
    };

    debug!("opening imap session");
    trace!("server: {server}");

    let transport = ImapSessionTransport::from_url(&server)?;
    let open = |app: &mut App| app.imap_session_open(&transport, sasl, opts);
    let (session, capability) = command(&mut app, open)?;

    Ok((ImapHost { app, session }, capability))
}

/// Runs one command on `app`, a silence an earlier one failed on
/// forgotten, the server's silence named above its failure when the read
/// of `app` timed out on it.
fn command<'a, T>(
    app: &mut App<'a>,
    run: impl FnOnce(&mut App<'a>) -> Result<T, ImapClientError>,
) -> Result<T> {
    app.modules.net.forget_silence();

    run(app).map_err(|err| {
        let err = anyhow::Error::from(err);

        match app.modules.net.silent() {
            Some(silent) => err.context(silent),
            None => err,
        }
    })
}

/// Watches `collection` over a held IDLE, until the connection ends or
/// `shutdown` is set.
///
/// The watch runs on this thread, its reads waking each second to look
/// at the shutdown, and each event it hands over is passed to `on_event`
/// before it reads on.
///
/// `resume` holds what the previous watch of the account knew, lent to
/// this one, which keeps it current and leaves it for the next one when
/// the connection is lost.
///
/// `on_open` is called once the session is authenticated and its mailbox
/// examined, right before the first wait.
pub fn watch_idle(
    config: &ImapConfig,
    collection: &str,
    timeout: Option<Duration>,
    resume: &mut Option<ImapMailboxWatchState>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let opts = ImapMailboxWatchOptions {
        idle_timeout: timeout,
        poll: None,
    };

    watch(
        config, collection, opts, resume, shutdown, on_open, on_event,
    )
}

/// Watches `collection` the same way, re-reading on an interval instead
/// of holding IDLE.
///
/// For a server whose IDLE cannot be trusted: it costs a re-read per
/// interval and notices a change that much later, which is why it is
/// asked for rather than fallen back on.
///
/// `on_open` is called once the session is authenticated and its mailbox
/// examined, right before the first wait.
pub fn watch_poll(
    config: &ImapConfig,
    collection: &str,
    interval: Option<Duration>,
    resume: &mut Option<ImapMailboxWatchState>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let opts = ImapMailboxWatchOptions {
        idle_timeout: None,
        poll: Some(interval.unwrap_or(POLL_INTERVAL)),
    };

    watch(
        config, collection, opts, resume, shutdown, on_open, on_event,
    )
}

/// Opens the session and runs the watch on it until it ends.
///
/// Every command of the session, its opening included, waits [`SILENCE`]
/// at most for the server, so one that never completes (a DONE, an
/// EXAMINE, a UID FETCH) fails the watch, which reconnects and resumes;
/// an IDLE waits as long as the watch's own clock asks, each of its reads
/// naming its own deadline. A watch interrupted while it waits leaves its
/// IDLE running: the stream is closed with its app, a shutdown asking
/// nothing more of the server.
///
/// A failure other than a lost connection drops `resume`: a refusal takes
/// a new baseline, a mailbox recreated meanwhile refusing the state of
/// the old one forever.
fn watch(
    config: &ImapConfig,
    collection: &str,
    opts: ImapMailboxWatchOptions,
    resume: &mut Option<ImapMailboxWatchState>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let (mut host, capability) = connect(config, &mut SecretResolver::new(), shutdown)?;
    let watched = Mailbox::try_from(collection.to_string())
        .map_err(|err| anyhow!("Invalid mailbox name `{collection}`: {err}"))?;

    if resume.is_some() {
        debug!("resuming the imap watch from what the last one knew");
    }

    let mut on_open = Some(on_open);
    host.app.modules.watch.sink = Some(Box::new(move |ask| match ask {
        ImapMailboxWatchYield::Open(()) => {
            if let Some(on_open) = on_open.take() {
                on_open();
            }
        }
        ImapMailboxWatchYield::Emit(event) => {
            for event in translate(event) {
                on_event(event, None);
            }
        }
    }));

    let ImapHost { app, session } = &mut host;
    let watched = command(app, |app| {
        app.imap_mailbox_watch(session, &capability, watched, resume, opts)
    });

    match watched {
        Ok(_) => Ok(()),
        Err(_) if shutdown.load(Ordering::SeqCst) => Ok(()),
        Err(err) => {
            let lost = err.downcast_ref::<ImapClientError>();

            if !lost.is_some_and(ImapClientError::is_connection_lost) {
                *resume = None;
            }

            Err(err.context("imap watch failed"))
        }
    }
}

/// Maps one io-imap delta onto carillon's vocabulary.
///
/// A flag delta names every flag that moved at once, and a hook fires
/// for one flag, so a delta of several becomes several events.
fn translate(event: ImapMailboxWatchEvent) -> Vec<WatchEvent> {
    match event {
        ImapMailboxWatchEvent::EnvelopeAdded { uid, .. } => vec![WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: uid.to_string(),
        }],
        ImapMailboxWatchEvent::EnvelopeRemoved { uid } => vec![WatchEvent::ItemRemoved {
            domain: WatchDomain::Message,
            id: uid.to_string(),
        }],
        ImapMailboxWatchEvent::FlagsAdded { uid, flags } => render_flags(&flags)
            .into_iter()
            .map(|flag| WatchEvent::FlagAdded {
                domain: WatchDomain::Message,
                id: uid.to_string(),
                flag,
            })
            .collect(),
        ImapMailboxWatchEvent::FlagsRemoved { uid, flags } => render_flags(&flags)
            .into_iter()
            .map(|flag| WatchEvent::FlagRemoved {
                domain: WatchDomain::Message,
                id: uid.to_string(),
                flag,
            })
            .collect(),
    }
}

/// Renders IMAP flags under the names JMAP and Maildir report, so
/// `$flag` reads `Seen` on every backend; other keywords stay as sent.
fn render_flags(flags: &[Flag<'static>]) -> BTreeSet<String> {
    flags
        .iter()
        .map(|flag| match flag {
            Flag::Answered => String::from("Answered"),
            Flag::Deleted => String::from("Deleted"),
            Flag::Draft => String::from("Draft"),
            Flag::Flagged => String::from("Flagged"),
            Flag::Seen => String::from("Seen"),
            Flag::Keyword(atom) if atom.as_ref().eq_ignore_ascii_case("$forwarded") => {
                String::from("Passed")
            }
            flag => flag.to_string(),
        })
        .collect()
}

/// A second connection, opened lazily, turning a UID into the envelope a
/// notification wants.
///
/// The watch connection is busy holding IDLE, so resolving rides its own,
/// an app of its own, its credential and proxy password resolved for it,
/// opened on the first arrival a hook asks about, its reads looking at
/// the shutdown flag and failing after [`SILENCE`] of silence, so a
/// silent server holds neither a Ctrl+C nor the watch for long.
pub struct Resolver<'a> {
    config: &'a ImapConfig,
    mailbox: &'a str,
    shutdown: &'a Arc<AtomicBool>,
    host: Option<ImapHost<'a>>,
}

impl<'a> Resolver<'a> {
    /// Prepares a resolver, opening nothing until something is resolved.
    pub fn new(config: &'a ImapConfig, mailbox: &'a str, shutdown: &'a Arc<AtomicBool>) -> Self {
        Self {
            config,
            mailbox,
            shutdown,
            host: None,
        }
    }

    /// Fetches the envelope of `uid`, reconnecting once when the session
    /// turns out to be dead, and drops a session a fetch failed on.
    pub fn summary(&mut self, uid: &str) -> Result<ItemSummary> {
        let fetched = match self.fetch(uid) {
            Ok(summary) => return Ok(summary),
            Err(err) if self.shutdown.load(Ordering::SeqCst) => Err(err),
            Err(err) => {
                debug!("resolver session lost, reconnecting: {err:#}");
                self.host = None;
                self.fetch(uid)
            }
        };

        if fetched.is_err() {
            self.host = None;
        }

        fetched
    }

    /// Reads the envelope of `uid`, leaving out the FETCH of any other
    /// message a server adds.
    fn fetch(&mut self, uid: &str) -> Result<ItemSummary> {
        let mailbox = Mailbox::try_from(self.mailbox.to_string())
            .map_err(|err| anyhow!("Invalid mailbox name `{}`: {err}", self.mailbox))?;

        let parsed = uid
            .parse::<u32>()
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| anyhow!("Invalid UID `{uid}`"))?;

        let host = match &mut self.host {
            Some(host) => host,
            None => {
                let resolver = &mut SecretResolver::new();
                let (host, _capability) = connect(self.config, resolver, self.shutdown)?;
                self.host.insert(host)
            }
        };

        let ImapHost { app, session } = host;
        command(app, |app| {
            app.imap_mailbox_examine(session, mailbox, Default::default())
        })?;

        let items =
            MacroOrMessageDataItemNames::MessageDataItemNames(vec![MessageDataItemName::Envelope]);
        let opts = ImapMessageFetchOptions {
            uid: true,
            modifiers: Vec::new(),
        };

        let handle = session.handle;
        let items = command(app, |app| {
            app.run(|io| session.run(imap_message_fetch_first(io, handle, parsed, items, opts)))
        })?;

        Ok(summarize(items.into_inner()))
    }
}

/// Folds a FETCH response into what the hook templates expose.
fn summarize(items: Vec<MessageDataItem<'static>>) -> ItemSummary {
    let mut summary = ItemSummary::default();

    for item in items {
        let MessageDataItem::Envelope(envelope) = item else {
            continue;
        };

        summary.subject = text(&envelope.subject);
        summary.date = nstring(&envelope.date);

        if let Some(from) = envelope.from.first() {
            summary.from_name = text(&from.name);
            summary.from_addr = address(from);
        }

        if let Some(to) = envelope.to.first() {
            summary.to_name = text(&to.name);
            summary.to_addr = address(to);
        }
    }

    summary
}

/// Renders an address as `mailbox@host`, when both parts are present.
fn address(address: &Address<'static>) -> Option<String> {
    let mailbox = nstring(&address.mailbox)?;
    let host = nstring(&address.host)?;
    Some(format!("{mailbox}@{host}"))
}

/// Reads an IMAP NString holding text or a phrase, its RFC 2047 encoded
/// words decoded, dropping NIL and empties.
fn text(value: &NString<'static>) -> Option<String> {
    let value = value.0.as_ref()?;
    let value = rfc2047::decode_text(value.as_ref()).into_owned();
    (!value.is_empty()).then_some(value)
}

/// Reads an IMAP NString as a plain string, dropping NIL and empties.
fn nstring(value: &NString<'static>) -> Option<String> {
    let value = value.0.as_ref()?;
    let value = String::from_utf8_lossy(value.as_ref()).trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Parses an IMAP server string into a URL.
///
/// A bare authority (`imap.example.org[:port]`) is read as
/// `imaps://<authority>`, so a portless value stays secure; an `imap://`,
/// `imaps://` or `unix://` URL is used verbatim.
pub fn parse_server(server: &str) -> Result<Url> {
    match Url::parse(server) {
        Ok(url) => Ok(url),
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            Ok(Url::parse(&format!("imaps://{server}"))?)
        }
        Err(err) => Err(err.into()),
    }
}

/// The code of an IMAP refusal in an error chain: a completion naming
/// `NOPERM` is `permission-denied`, one naming `OVERQUOTA`
/// `quota-exceeded`, and one naming `NONEXISTENT`, which only a command
/// naming the watched mailbox meets, `mailbox-not-found` (RFC 5530 §3).
pub(crate) fn refusal_code(cause: &(dyn std::error::Error + 'static)) -> Option<ErrorCode> {
    let status = cause.downcast_ref::<ImapClientError>()?.status()?;

    match status.code.as_ref()? {
        Code::OverQuota => Some(ErrorCode::QuotaExceeded),
        Code::Other(code) if code.inner().eq_ignore_ascii_case(b"NOPERM") => {
            Some(ErrorCode::PermissionDenied)
        }
        Code::Other(code) if code.inner().eq_ignore_ascii_case(b"NONEXISTENT") => {
            Some(ErrorCode::MailboxNotFound)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
        sync::mpsc,
        thread,
    };

    use io_imap::types::envelope::Envelope;
    use pimalaya_cli::error::{ErrorReport, with_code};
    use toml::from_str;

    use crate::imap::*;

    /// Starts a server with no QRESYNC taking one connection per entry
    /// of `sessions`, a UIDVALIDITY and the UIDs it lists. Each answers
    /// one read of the mailbox, then closes on the next.
    fn serve(sessions: Vec<(u32, Vec<u32>)>) -> ImapConfig {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            for (uid_validity, uids) in sessions {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };

                session(stream, uid_validity, &uids);
            }
        });

        from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n"
        ))
        .unwrap()
    }

    fn session(mut stream: TcpStream, uid_validity: u32, uids: &[u32]) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut examined = false;

        stream
            .write_all(b"* PREAUTH [CAPABILITY IMAP4rev1] ready\r\n")
            .unwrap();

        loop {
            let mut line = String::new();

            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }

            let mut words = line.split_whitespace();
            let tag = words.next().unwrap_or_default();

            let data = match words.next().unwrap_or_default() {
                "EXAMINE" if examined => return,
                "EXAMINE" => {
                    examined = true;
                    let exists = uids.len();
                    format!("* {exists} EXISTS\r\n* OK [UIDVALIDITY {uid_validity}] valid\r\n")
                }
                "UID" => uids
                    .iter()
                    .enumerate()
                    .map(|(seq, uid)| format!("* {} FETCH (UID {uid} FLAGS ())\r\n", seq + 1))
                    .collect(),
                _ => String::new(),
            };

            let answer = format!("{data}{tag} OK done\r\n");
            stream.write_all(answer.as_bytes()).unwrap();
        }
    }

    /// Runs one polling watch until its first event, answering what it
    /// ended on, the events it reported, and how many of them came before
    /// the session was reported open, `None` when it never was.
    fn poll(
        config: &ImapConfig,
        resume: &mut Option<ImapMailboxWatchState>,
    ) -> (Result<()>, Vec<WatchEvent>, Option<usize>) {
        let shutdown = Arc::new(AtomicBool::new(false));
        let events = RefCell::new(Vec::new());
        let opened = Cell::new(None);
        let interval = Some(Duration::from_millis(10));

        let on_open = || opened.set(Some(events.borrow().len()));
        let on_event = |event, _| {
            events.borrow_mut().push(event);
            shutdown.store(true, Ordering::SeqCst);
        };
        let result = watch_poll(
            config, "INBOX", interval, resume, &shutdown, on_open, on_event,
        );

        (result, events.into_inner(), opened.get())
    }

    #[test]
    fn a_watch_reopened_after_a_lost_connection_reports_what_moved_meanwhile() {
        let config = serve(vec![(1, vec![1]), (1, vec![1, 2])]);
        let mut resume = None;

        let (lost, events, _) = poll(&config, &mut resume);
        assert!(lost.is_err());
        assert!(events.is_empty(), "got {events:?}");
        assert!(resume.is_some());

        let (_, events, opened) = poll(&config, &mut resume);
        assert_eq!(Some(0), opened, "the session opens before it reports");
        assert_eq!(
            vec![WatchEvent::ItemAdded {
                domain: WatchDomain::Message,
                id: String::from("2"),
            }],
            events
        );
    }

    #[test]
    fn a_mailbox_recreated_meanwhile_takes_a_new_baseline() {
        let config = serve(vec![(1, vec![1]), (2, vec![1, 2])]);
        let mut resume = None;

        let (lost, _, _) = poll(&config, &mut resume);
        assert!(lost.is_err());
        assert!(resume.is_some());

        let (refused, events, _) = poll(&config, &mut resume);
        assert!(refused.is_err());
        assert!(events.is_empty(), "got {events:?}");
        assert!(resume.is_none());
    }

    /// Starts a server refusing every authentication, taking one
    /// connection.
    fn refuse_auth() -> ImapConfig {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            stream
                .write_all(b"* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\r\n")
                .unwrap();

            loop {
                let mut line = String::new();

                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }

                let mut words = line.split_whitespace();
                let tag = words.next().unwrap_or_default();
                let answer = match words.next().unwrap_or_default() {
                    "AUTHENTICATE" | "LOGIN" => {
                        format!("{tag} NO [AUTHENTICATIONFAILED] refused\r\n")
                    }
                    _ => format!("{tag} OK done\r\n"),
                };

                if stream.write_all(answer.as_bytes()).is_err() {
                    return;
                }
            }
        });

        from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n\
             sasl.plain.username = \"alice\"\n\
             sasl.plain.password.raw = \"wrong\"\n"
        ))
        .unwrap()
    }

    /// A session the server refuses to authenticate is never reported
    /// open, only lost.
    #[test]
    fn a_refused_authentication_never_opens_the_session() {
        let config = refuse_auth();

        let (result, events, opened) = poll(&config, &mut None);
        assert!(result.is_err());
        assert!(events.is_empty(), "got {events:?}");
        assert_eq!(None, opened);
    }

    /// Starts a server refusing every EXAMINE with the response code
    /// `code`, or answering none when `None`, taking any number of
    /// connections.
    fn refuse(code: Option<&'static str>) -> ImapConfig {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());

                stream
                    .write_all(b"* PREAUTH [CAPABILITY IMAP4rev1] ready\r\n")
                    .unwrap();

                loop {
                    let mut line = String::new();

                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }

                    let mut words = line.split_whitespace();
                    let tag = words.next().unwrap_or_default();
                    let answer = match (words.next().unwrap_or_default(), code) {
                        ("EXAMINE", Some(code)) => format!("{tag} NO [{code}] refused\r\n"),
                        ("EXAMINE", None) => continue,
                        _ => format!("{tag} OK done\r\n"),
                    };

                    if stream.write_all(answer.as_bytes()).is_err() {
                        break;
                    }
                }
            }
        });

        from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n"
        ))
        .unwrap()
    }

    /// The watch's failure carries the code, and so does the failure
    /// object a command failing with it prints.
    #[test]
    fn a_watch_refused_with_noperm_is_permission_denied() {
        let config = refuse(Some("NOPERM"));

        let (result, _, _) = poll(&config, &mut None);
        let err = result.unwrap_err();
        assert_eq!(
            Some(ErrorCode::PermissionDenied),
            crate::error::code(&err),
            "{err:#}"
        );

        let report = ErrorReport::<ErrorCode>::from(with_code(err, crate::error::code));
        let report = serde_json::to_value(&report).unwrap();
        assert_eq!("permission-denied", report["code"], "{report}");
    }

    /// A mailbox the server refuses to examine fails the watch before it
    /// is ever reported open, a missing one coded so.
    #[test]
    fn a_refused_examine_never_opens_the_session() {
        let config = refuse(Some("NONEXISTENT"));

        let (result, events, opened) = poll(&config, &mut None);
        let err = result.unwrap_err();
        let code = crate::error::code(&err);
        assert_eq!(Some(ErrorCode::MailboxNotFound), code, "{err:#}");
        assert!(events.is_empty(), "got {events:?}");
        assert_eq!(None, opened);
    }

    /// The resolver's own connection keeps the server's refusal typed.
    #[test]
    fn a_resolve_refused_with_overquota_is_quota_exceeded() {
        let config = refuse(Some("OVERQUOTA"));
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut resolver = Resolver::new(&config, "INBOX", &shutdown);

        let err = resolver.summary("1").unwrap_err();
        assert_eq!(
            Some(ErrorCode::QuotaExceeded),
            crate::error::code(&err),
            "{err:#}"
        );
    }

    #[test]
    fn a_resolve_the_server_never_answers_fails() {
        let config = refuse(None);
        let (sent, got) = mpsc::channel();

        thread::spawn(move || {
            let shutdown = Arc::new(AtomicBool::new(false));
            let mut resolver = Resolver::new(&config, "INBOX", &shutdown);
            let summary = resolver.summary("1").map(|_| ());
            sent.send(summary).unwrap();
        });

        let err = got.recv_timeout(SILENCE * 5).unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("sent nothing"), "{err:#}");
    }

    /// Starts a server holding INBOX with UID 1, each IDLE announcing the
    /// next UID of `arrivals` then waiting for DONE, the IDLE past them
    /// held.
    fn idling(arrivals: Vec<u32>) -> ImapConfig {
        idle_server(arrivals, false)
    }

    /// Starts a server as [`idling`] does, also offering QRESYNC when
    /// `qresync`, its mailbox answering `HIGHESTMODSEQ 0` as a mailbox
    /// never written does.
    fn idle_server(arrivals: Vec<u32>, qresync: bool) -> ImapConfig {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut uids = vec![1];
            let mut arrivals = arrivals.into_iter();
            let greeting: &[u8] = match qresync {
                true => b"* PREAUTH [CAPABILITY IMAP4rev1 IDLE ENABLE CONDSTORE QRESYNC] ready\r\n",
                false => b"* PREAUTH [CAPABILITY IMAP4rev1 IDLE] ready\r\n",
            };

            stream.write_all(greeting).unwrap();

            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }

                let mut words = line.split_whitespace();
                let tag = words.next().unwrap_or_default();
                let data = match words.next().unwrap_or_default() {
                    "ENABLE" => String::from("* ENABLED QRESYNC\r\n"),
                    "EXAMINE" => {
                        let exists = uids.len();
                        let modseq = match qresync {
                            true => "* OK [HIGHESTMODSEQ 0] modseq\r\n",
                            false => "",
                        };
                        format!("* {exists} EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n{modseq}")
                    }
                    "UID" => uids
                        .iter()
                        .enumerate()
                        .map(|(seq, uid)| format!("* {} FETCH (UID {uid} FLAGS ())\r\n", seq + 1))
                        .collect(),
                    "IDLE" => {
                        let _ = stream.write_all(b"+ idling\r\n");

                        if let Some(uid) = arrivals.next() {
                            uids.push(uid);
                            let exists = format!("* {} EXISTS\r\n", uids.len());
                            let _ = stream.write_all(exists.as_bytes());
                        }

                        if reader.read_line(&mut String::new()).unwrap_or(0) == 0 {
                            return;
                        }
                        String::new()
                    }
                    _ => String::new(),
                };

                let answer = format!("{data}{tag} OK done\r\n");
                if stream.write_all(answer.as_bytes()).is_err() {
                    return;
                }
            }
        });

        from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n"
        ))
        .unwrap()
    }

    /// A resolve that fails drops its session, so the next one opens a
    /// fresh one rather than reusing a session it failed on.
    #[test]
    fn a_failed_resolve_drops_its_session() {
        let config = refuse(Some("OVERQUOTA"));
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut resolver = Resolver::new(&config, "INBOX", &shutdown);

        assert!(resolver.summary("1").is_err());
        assert!(resolver.host.is_none());
    }

    /// Runs `watch` on a thread of its own, failing the test when it has
    /// not returned within `patience`.
    fn within<T: Send + 'static>(
        patience: Duration,
        watch: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (sent, got) = mpsc::channel();
        thread::spawn(move || sent.send(watch()).unwrap());
        got.recv_timeout(patience)
            .expect("the watch returned in time")
    }

    /// A shutdown requested while the watch holds IDLE ends it within a
    /// slice, as a success.
    #[test]
    fn an_interrupted_idle_returns_within_a_slice() {
        let config = idling(Vec::new());

        let (result, resume, waited) = within(Duration::from_secs(10), move || {
            let shutdown = Arc::new(AtomicBool::new(false));
            let stopper = shutdown.clone();
            let mut resume = None;

            let on_open = move || {
                thread::spawn(move || {
                    thread::sleep(crate::app::net::SLICE * 3);
                    crate::poll::stop(&stopper);
                });
            };

            let started = std::time::Instant::now();
            let result = watch_idle(
                &config,
                "INBOX",
                None,
                &mut resume,
                &shutdown,
                on_open,
                |_, _| (),
            );

            (
                result.map_err(|err| format!("{err:#}")),
                resume,
                started.elapsed(),
            )
        });

        assert!(result.is_ok(), "{result:?}");
        assert!(resume.is_some());
        assert!(waited < crate::app::net::SLICE * 6, "{waited:?}");
    }

    /// A shutdown requested while a polling watch sleeps between two
    /// re-reads ends it at once, however long its interval.
    #[test]
    fn a_shutdown_ends_a_polling_watch_asleep() {
        let config = idling(Vec::new());

        let result = within(Duration::from_secs(10), move || {
            let shutdown = Arc::new(AtomicBool::new(false));
            let stopper = shutdown.clone();
            let interval = Some(Duration::from_secs(60));

            let on_open = move || {
                thread::spawn(move || {
                    thread::sleep(crate::app::net::SLICE * 3);
                    crate::poll::stop(&stopper);
                });
            };

            let watched = watch_poll(
                &config,
                "INBOX",
                interval,
                &mut None,
                &shutdown,
                on_open,
                |_, _| (),
            );
            watched.map_err(|err| format!("{err:#}"))
        });

        assert!(result.is_ok(), "{result:?}");
    }

    /// A mailbox never written answers `HIGHESTMODSEQ 0` under QRESYNC:
    /// the watch still opens and reports the first arrival.
    #[test]
    fn a_mailbox_at_modseq_zero_reports_its_first_arrival() {
        let config = idle_server(vec![2], true);

        let (result, events) = within(Duration::from_secs(10), move || {
            let shutdown = Arc::new(AtomicBool::new(false));
            let mut events = Vec::new();

            let on_event = |event, _| {
                events.push(event);
                crate::poll::stop(&shutdown);
            };
            let result = watch_idle(
                &config,
                "INBOX",
                None,
                &mut None,
                &shutdown,
                || (),
                on_event,
            );

            (result.map_err(|err| format!("{err:#}")), events)
        });

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            vec![WatchEvent::ItemAdded {
                domain: WatchDomain::Message,
                id: String::from("2"),
            }],
            events
        );
    }

    /// A server that never completes the DONE ending an IDLE fails the
    /// watch once its silence passed, the state kept for the reconnect,
    /// instead of holding the account for ever.
    #[test]
    fn a_done_the_server_never_completes_fails_the_watch() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let greeting = b"* PREAUTH [CAPABILITY IMAP4rev1 IDLE] ready\r\n";
            stream.write_all(greeting).unwrap();

            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }

                let mut words = line.split_whitespace();
                let tag = words.next().unwrap_or_default();
                let data = match words.next().unwrap_or_default() {
                    "EXAMINE" => String::from("* 1 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n"),
                    "UID" => String::from("* 1 FETCH (UID 1 FLAGS ())\r\n"),
                    "IDLE" => {
                        let _ = stream.write_all(b"+ idling\r\n* 2 EXISTS\r\n");
                        let _ = reader.read_line(&mut String::new());
                        thread::sleep(SILENCE * 10);
                        return;
                    }
                    _ => String::new(),
                };

                let answer = format!("{data}{tag} OK done\r\n");
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });

        let config: ImapConfig = from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n"
        ))
        .unwrap();

        let (result, resume) = within(SILENCE * 5, move || {
            let shutdown = Arc::new(AtomicBool::new(false));
            let mut resume = None;
            let result = watch_idle(
                &config,
                "INBOX",
                None,
                &mut resume,
                &shutdown,
                || (),
                |_, _| (),
            );

            (result.map_err(|err| format!("{err:#}")), resume)
        });

        let err = result.unwrap_err();
        assert!(err.contains("sent nothing"), "{err}");
        assert!(resume.is_some());
    }

    /// The silence a command failed on labels that command alone: the
    /// next one on the same session, failing on the stream's end, is not
    /// taken for a silent server.
    #[test]
    fn a_silence_labels_its_own_command_alone() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream
                .write_all(b"* PREAUTH [CAPABILITY IMAP4rev1] ready\r\n")
                .unwrap();
            reader.read_line(&mut String::new()).unwrap();
            thread::sleep(SILENCE + Duration::from_secs(1));
        });

        let config: ImapConfig = from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n"
        ))
        .unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let (mut host, _) = connect(&config, &mut SecretResolver::new(), &shutdown).unwrap();
        let ImapHost { app, session } = &mut host;
        let inbox = || Mailbox::try_from(String::from("INBOX")).unwrap();

        let examine =
            |app: &mut App| app.imap_mailbox_examine(session, inbox(), Default::default());
        let silent = command(app, examine).unwrap_err();
        assert!(format!("{silent:#}").contains("sent nothing"), "{silent:#}");

        let examine =
            |app: &mut App| app.imap_mailbox_examine(session, inbox(), Default::default());
        let ended = command(app, examine).unwrap_err();
        assert!(!format!("{ended:#}").contains("sent nothing"), "{ended:#}");
    }

    /// An arrival whose envelope cannot be read, the resolver's server
    /// staying silent, holds the watch until the resolver gives up, then
    /// the next arrival is reported after it.
    #[test]
    fn a_second_arrival_is_reported_after_a_silent_resolver() {
        let config = idling(vec![2, 3]);
        let silent = refuse(None);

        let (result, events, resolved) = within(SILENCE * 6, move || {
            let shutdown = Arc::new(AtomicBool::new(false));
            let stopper = shutdown.clone();
            let mut resolver = Resolver::new(&silent, "INBOX", &shutdown);
            let mut events = Vec::new();
            let mut resolved = Vec::new();

            let on_event = |event: WatchEvent, _| {
                if let WatchEvent::ItemAdded { id, .. } = &event {
                    resolved.push(resolver.summary(id).is_ok());
                }

                events.push(event);

                if events.len() == 2 {
                    crate::poll::stop(&stopper);
                }
            };

            let result = watch_idle(
                &config,
                "INBOX",
                None,
                &mut None,
                &shutdown,
                || (),
                on_event,
            );

            (result.map_err(|err| format!("{err:#}")), events, resolved)
        });

        assert!(result.is_ok(), "{result:?}");
        let added = |id: &str| WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: id.to_string(),
        };
        assert_eq!(vec![added("2"), added("3")], events);
        assert_eq!(vec![false, false], resolved);
    }

    /// Starts a server offering SCRAM-SHA-256 alone, taking `sessions`
    /// connections and refusing each exchange once it read the client's
    /// first message, which it sends back.
    fn scram(sessions: usize) -> (ImapConfig, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, got) = mpsc::channel();

        thread::spawn(move || {
            for _ in 0..sessions {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());

                stream
                    .write_all(b"* OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=SCRAM-SHA-256] ready\r\n")
                    .unwrap();

                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut words = line.split_whitespace();
                let tag = words.next().unwrap_or_default().to_string();
                let first = words.nth(2).unwrap_or_default().to_string();
                sent.send(first).unwrap();

                let refusal = format!("{tag} NO [AUTHENTICATIONFAILED] refused\r\n");
                let _ = stream.write_all(refusal.as_bytes());
            }
        });

        let config = from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://{addr}\"\n\
             sasl.scram-sha-256.username = \"alice\"\n\
             sasl.scram-sha-256.password.raw = \"secret\"\n"
        ))
        .unwrap();

        (config, got)
    }

    /// Each connection of a session runs the proxy password command again,
    /// as it resolves the credential again: the resolver's first fetch and
    /// its retry on a fresh connection run it twice.
    #[cfg(unix)]
    #[test]
    fn each_connection_resolves_the_proxy_password_again() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let config: ImapConfig = from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"imap://127.0.0.1:1\"\n\
             proxy.url = \"http://127.0.0.1:1\"\nproxy.username = \"u\"\n\
             proxy.password.command = \"echo run >> '{}'; echo p\"\n",
            runs.display()
        ))
        .unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));

        let mut resolver = Resolver::new(&config, "INBOX", &shutdown);
        assert!(resolver.summary("1").is_err());

        let runs = std::fs::read_to_string(&runs).unwrap();
        assert_eq!(2, runs.lines().count(), "{runs}");
    }

    /// Each SCRAM session sends a client nonce drawn for it from the
    /// random module, never an empty one, nor the nonce of another
    /// session.
    #[test]
    fn a_scram_session_sends_a_drawn_nonce() {
        use mime::codec::base64;

        let (config, got) = scram(2);
        let mut nonces = Vec::new();

        for _ in 0..2 {
            let opened = probe(&config, &mut SecretResolver::new());
            assert!(opened.is_err());

            let first = got.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut decoded = Vec::new();
            assert!(base64::decode_b(first.as_bytes(), &mut decoded), "{first}");
            let first = String::from_utf8(decoded).unwrap();
            let nonce = first.split("r=").nth(1).unwrap_or_default().to_owned();
            assert_eq!(24, nonce.len(), "{first}");
            nonces.push(nonce);
        }

        assert_ne!(nonces[0], nonces[1]);
    }

    /// An envelope address of `name`, `mailbox` and `host`.
    fn party(name: &'static str, mailbox: &'static str, host: &'static str) -> Address<'static> {
        Address {
            name: NString::try_from(name).unwrap(),
            adl: NString::NIL,
            mailbox: NString::try_from(mailbox).unwrap(),
            host: NString::try_from(host).unwrap(),
        }
    }

    #[test]
    fn an_envelope_is_read_with_its_encoded_words_decoded() {
        let envelope = Envelope {
            date: NString::try_from("Tue, 17 Nov 2026 09:00:00 +0100").unwrap(),
            subject: NString::try_from("=?UTF-8?Q?R=C3=A9union?= =?UTF-8?Q?_lundi?=").unwrap(),
            from: vec![party("=?ISO-8859-1?Q?Andr=E9?=", "andre", "example.org")],
            sender: Vec::new(),
            reply_to: Vec::new(),
            to: vec![party("=?UTF-8?B?w4lsb2RpZQ==?=", "elodie", "example.org")],
            cc: Vec::new(),
            bcc: Vec::new(),
            in_reply_to: NString::NIL,
            message_id: NString::NIL,
        };

        let summary = summarize(vec![MessageDataItem::Envelope(envelope)]);

        assert_eq!(Some("Réunion lundi"), summary.subject.as_deref());
        assert_eq!(Some("André"), summary.from_name.as_deref());
        assert_eq!(Some("andre@example.org"), summary.from_addr.as_deref());
        assert_eq!(Some("Élodie"), summary.to_name.as_deref());
    }

    /// IMAP flags reach a hook under the names JMAP and Maildir give
    /// them, `$flag` reading `Seen` rather than `\Seen`.
    #[test]
    fn a_flag_delta_is_reported_under_the_shared_names() {
        let flags = vec![
            Flag::Seen,
            Flag::Answered,
            Flag::Flagged,
            Flag::Deleted,
            Flag::Draft,
            Flag::try_from("$Forwarded").unwrap(),
            Flag::try_from("$Junk").unwrap(),
        ];
        let uid = NonZeroU32::new(7).unwrap();

        let named: BTreeSet<String> = translate(ImapMailboxWatchEvent::FlagsAdded { uid, flags })
            .into_iter()
            .map(|event| match event {
                WatchEvent::FlagAdded { flag, .. } => flag,
                other => panic!("not a flag added: {other:?}"),
            })
            .collect();

        let shared = [
            "Answered", "Deleted", "Draft", "Flagged", "Passed", "Seen", "$Junk",
        ];
        assert_eq!(BTreeSet::from(shared.map(String::from)), named);
    }
}
