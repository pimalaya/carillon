//! # IMAP
//!
//! The IMAP backend: the binding an `imap` block translates into, the
//! mailbox watch, and the envelope resolution a hook may ask for.
//!
//! The watch is io-pim's `pim_watch` over io-imap's binding, which holds
//! IDLE, or polls, and emits UID-keyed changes, named by the server under
//! QRESYNC and diffed locally without it. It owns the reconnection: a
//! lost session is opened again after a doubling delay, what the watch
//! knew handed to the next one, which reports what moved meanwhile. This
//! module runs it on an [`App`] of its own on the account's thread, each
//! event the app's events module hands over translated as it comes, so
//! carillon owns no watcher.
//!
//! A change names a UID, never a subject, so [`Resolver`] reads the
//! envelope on a second endpoint, an app of its own.

use std::{
    collections::BTreeSet,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use io_free::{io::Io, run::Run};
use io_imap::{
    client::{ImapRunIo, ImapSession, error::ImapClientError},
    pim::ImapPimConfig,
    rfc3501::{
        examine::imap_mailbox_examine,
        fetch::{ImapMessageFetchOptions, imap_message_fetch_first},
    },
    session::{ImapSessionOpenOptions, ImapSessionTransport, default_alpn},
    types::{
        core::NString,
        envelope::Address,
        fetch::{MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName},
        mailbox::Mailbox,
        response::Code,
    },
    watch::ImapMailboxWatchState,
};
use io_pim::{
    capability::PimDomain,
    endpoint::{PimEndpoint, PimEndpointSessionLocal, PimMemo},
    mail::{flag::PimFlag, message::PimMessageTrash},
    run::PimRun,
    watch::{
        PimChange, PimEvent, PimWatchCollection, PimWatchOptions, PimWatchParams, PimWatchSession,
    },
};
use log::debug;
use mime::codec::rfc2047;
use pimalaya_config::secret::{Secret, SecretResolver};
use url::{ParseError, Url};

use crate::{
    app::{
        App, AppView,
        net::{SILENCE, labelled},
    },
    config::imap::{ImapConfig, ImapWatchConfig, resolve_auto_id_params},
    endpoint::{FreshEndpoint, resolved, retried_once},
    error::{self, ErrorCode},
    event::{ItemSummary, WatchDomain, WatchEvent},
};

/// How long a polling watch waits between two re-reads, unless the
/// config says otherwise.
const POLL_INTERVAL: Duration = Duration::from_secs(60);

/// What the watch reports beside its changes.
pub struct ImapWatchReport<O, L, E> {
    /// Called once each session's mailbox is examined, right before its
    /// first wait.
    pub on_open: O,
    /// Called with the failure of each session lost, the watch opening
    /// another after a delay.
    pub on_lost: L,
    /// Called with each change.
    pub on_event: E,
}

/// The binding of an `imap` block and the secret of its SASL mechanism.
///
/// A mechanism needing a host is refused over a server URL naming none,
/// a local socket.
pub fn binding(config: &ImapConfig) -> Result<(ImapPimConfig, Option<Secret>)> {
    let server = parse_server(&config.server)?;

    let (sasl, secret) = match &config.sasl {
        Some(_) if server.host_str().is_none() => {
            bail!("Cannot derive host from IMAP server `{server}`")
        }
        Some(sasl) => {
            let (sasl, secret) = sasl.to_pim();
            (Some(sasl), secret)
        }
        None => (None, None),
    };

    let binding = ImapPimConfig {
        transport: ImapSessionTransport::from_url(&server)?,
        session: ImapSessionOpenOptions {
            starttls: config.starttls,
            auto_id: resolve_auto_id_params(&config.id)?,
            sasl_ir: config.sasl_ir,
            alpn: config.alpn.clone().unwrap_or_else(default_alpn),
            ..Default::default()
        },
        sasl,
        sort_fallback: None,
    };

    Ok((binding, secret))
}

/// The view an IMAP session opens a connection with: the backend's TLS
/// and proxy, the proxy password resolved through `resolver`, each read
/// looking at `shutdown` and waiting [`SILENCE`] at most.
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
/// several backends of one account spawns each distinct credential command
/// once.
pub fn probe(config: &ImapConfig, resolver: &mut SecretResolver) -> Result<()> {
    open(config, resolver, &Arc::default())?;
    Ok(())
}

/// Opens a session on an app of its own, its reads looking at
/// `shutdown`: the credential, then the proxy password, resolved through
/// `resolver`.
///
/// Every protocol decision (transport from the scheme, STARTTLS ordering,
/// the `ID` quirk, the SASL-IR policy) belongs to io-imap's binding; this
/// only translates the config into it.
fn open(
    config: &ImapConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<(App<'static>, PimEndpoint<ImapPimConfig>)> {
    let (binding, secret) = binding(config)?;
    let mut endpoint = PimEndpoint::new(binding, resolved(secret, resolver)?);
    let mut app = App::from_view(view(config, resolver, shutdown)?);

    app.modules.net.forget_silence();
    let memo = &mut PimMemo::new();
    let opened = app.run(|io| PimEndpointSessionLocal::open(&mut endpoint, io, memo));
    let silent = app.modules.net.silent();
    opened.map_err(|err| labelled(error::pim(err), silent))?;

    Ok((app, endpoint))
}

/// Watches `collection` until `shutdown` is set, over a held IDLE, or
/// re-reading it every `poll` when given, for a server whose IDLE cannot
/// be trusted.
///
/// The watch runs on this thread, its reads waking each second to look at
/// the shutdown, and each event it emits reaches `report` before it reads
/// on. A session lost while shutting down is no news and is not reported.
///
/// `resume` holds what the watch knows, lent to it: a session lost keeps
/// it for the next one, a refusal drops it for a new baseline, and a
/// mailbox recreated meanwhile is taken as one silently.
///
/// The watch reconnects by itself, each session resolving its credential
/// and its proxy password again; it returns once `shutdown` ends it, or
/// with the failure it cannot try again (a server without IDLE and no
/// poll asked).
pub fn watch(
    config: &ImapConfig,
    collection: &str,
    poll: Option<Duration>,
    resume: &mut Option<ImapMailboxWatchState>,
    shutdown: &Arc<AtomicBool>,
    opts: PimWatchOptions,
    report: ImapWatchReport<
        impl FnMut(),
        impl FnMut(anyhow::Error),
        impl FnMut(WatchEvent, Option<ItemSummary>),
    >,
) -> Result<()> {
    let ImapWatchReport {
        mut on_open,
        mut on_lost,
        mut on_event,
    } = report;

    let (binding, secret) = binding(config)?;
    let mut endpoint = FreshEndpoint(PimEndpoint::new(binding, secret));
    let mut app = App::from_view(view(config, &mut SecretResolver::new(), shutdown)?);

    let renewed = config.clone();
    let renewing = shutdown.clone();
    app.modules.net.renew(Box::new(move || {
        let view = view(&renewed, &mut SecretResolver::new(), &renewing)?;
        Ok(view.net)
    }));

    if resume.is_some() {
        debug!("resuming the imap watch from what the last one knew");
    }

    let watching = shutdown.clone();
    app.modules.events.sink = Some(Box::new(move |event| match event {
        PimEvent::Session(PimWatchSession::Opened) => debug!("imap session opened"),
        PimEvent::Session(PimWatchSession::Watching) => on_open(),
        PimEvent::Session(PimWatchSession::Lost { error, retry }) => {
            match watching.load(Ordering::SeqCst) {
                true => debug!("imap session ended while shutting down: {error}"),
                false => on_lost(error::pim(error).context("imap watch failed")),
            }

            debug!("reopening the imap session in {retry:?}");
        }
        PimEvent::Changes(batch) => {
            for event in batch.changes.into_iter().flat_map(translate) {
                on_event(event, None);
            }
        }
    }));

    let mailbox = PimWatchCollection {
        domain: PimDomain::Mail,
        name: collection,
    };
    let params = PimWatchParams {
        collections: &[mailbox],
        poll,
        idle: idle_timeout(config),
    };

    let watched = app.watch(&mut endpoint, &mut PimMemo::new(), &params, resume, opts);
    watched.map_err(error::pim)
}

/// How long an IDLE is held before it is issued again, the config's
/// `watch.idle.timeout`, io-imap's own default when unset.
fn idle_timeout(config: &ImapConfig) -> Option<Duration> {
    match &config.watch {
        Some(ImapWatchConfig::Idle(idle)) => idle.timeout(),
        _ => None,
    }
}

/// The interval a polling watch re-reads its mailbox at, `interval` or
/// [`POLL_INTERVAL`].
pub fn poll_interval(interval: Option<Duration>) -> Duration {
    interval.unwrap_or(POLL_INTERVAL)
}

/// Maps one change onto carillon's vocabulary.
///
/// A flag change names every flag that moved at once, and a hook fires
/// for one flag, so a change of several becomes several events.
fn translate(change: PimChange) -> Vec<WatchEvent> {
    let domain = WatchDomain::Message;

    match change {
        PimChange::Added(id) => vec![WatchEvent::ItemAdded { domain, id }],
        PimChange::Removed(id) => vec![WatchEvent::ItemRemoved { domain, id }],
        PimChange::Edited(id) => vec![WatchEvent::ItemChanged { domain, id }],
        PimChange::FlagsAdded { id, flags } => render_flags(&flags)
            .into_iter()
            .map(|flag| WatchEvent::FlagAdded {
                domain,
                id: id.clone(),
                flag,
            })
            .collect(),
        PimChange::FlagsRemoved { id, flags } => render_flags(&flags)
            .into_iter()
            .map(|flag| WatchEvent::FlagRemoved {
                domain,
                id: id.clone(),
                flag,
            })
            .collect(),
    }
}

/// Renders IMAP flags under the names JMAP and Maildir report, so
/// `$flag` reads `Seen` on every backend; other keywords stay as sent.
fn render_flags(flags: &[PimFlag]) -> BTreeSet<String> {
    flags
        .iter()
        .map(|flag| {
            let shared = ["Answered", "Deleted", "Draft", "Flagged", "Seen"]
                .into_iter()
                .find(|name| match flag.raw.strip_prefix('\\') {
                    Some(raw) => raw.eq_ignore_ascii_case(name),
                    None => false,
                });

            match shared {
                Some(name) => String::from(name),
                None if flag.raw.eq_ignore_ascii_case("$forwarded") => String::from("Passed"),
                None => flag.raw.clone(),
            }
        })
        .collect()
}

/// A second endpoint, opened lazily, turning a UID into the envelope a
/// notification wants.
///
/// The watch's session is busy holding IDLE, so resolving rides its own,
/// an app of its own, its credential and proxy password resolved for it,
/// opened on the first arrival a hook asks about, its reads looking at
/// the shutdown flag and failing after [`SILENCE`] of silence, so a
/// silent server holds neither a Ctrl+C nor the watch for long.
pub struct Resolver<'a> {
    config: &'a ImapConfig,
    mailbox: &'a str,
    shutdown: &'a Arc<AtomicBool>,
    opened: Option<(App<'static>, PimEndpoint<ImapPimConfig>)>,
}

impl<'a> Resolver<'a> {
    /// Prepares a resolver, opening nothing until something is resolved.
    pub fn new(config: &'a ImapConfig, mailbox: &'a str, shutdown: &'a Arc<AtomicBool>) -> Self {
        Self {
            config,
            mailbox,
            shutdown,
            opened: None,
        }
    }

    /// Fetches the envelope of `uid`, reconnecting once when the session
    /// turns out to be dead, and drops a session a fetch failed on
    /// ([`retried_once`]), the server's silence named above the failure
    /// when a read timed out on it.
    pub fn summary(&mut self, uid: &str) -> Result<ItemSummary> {
        let parsed = uid
            .parse::<u32>()
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| anyhow!("Invalid UID `{uid}`"))?;

        let config = self.config;
        let mailbox = self.mailbox;
        let shutdown = self.shutdown;
        let (binding, _) = binding(config)?;
        let open = || open(config, &mut SecretResolver::new(), shutdown);

        retried_once(&mut self.opened, shutdown, open, |(app, endpoint)| {
            let session = endpoint.session_mut();
            let session = session.ok_or_else(|| anyhow!("The IMAP session is not open"))?;

            app.modules.net.forget_silence();
            let read = app.run(|io| envelope(io, &binding, session, mailbox, parsed));
            read.map_err(|err| labelled(err, app.modules.net.silent()))
        })
    }
}

/// Reads the envelope of `uid` in `mailbox` on `session`, the name of a
/// role read off the listing by `binding` as the watch reads it, leaving
/// out the FETCH of any other message a server adds.
async fn envelope<V: ImapRunIo>(
    io: Io<V>,
    binding: &ImapPimConfig,
    session: &mut ImapSession,
    mailbox: &str,
    uid: NonZeroU32,
) -> Result<ItemSummary> {
    let resolved = binding.mailbox_resolve(io, session, mailbox).await;
    let mailbox = Mailbox::try_from(resolved.map_err(error::pim)?)
        .map_err(|err| anyhow!("Invalid mailbox name `{mailbox}`: {err}"))?;

    let handle = session.handle;
    session.selected = None;
    let examine = imap_mailbox_examine(io, handle, mailbox, Default::default());
    session.run(examine).await?;

    let items =
        MacroOrMessageDataItemNames::MessageDataItemNames(vec![MessageDataItemName::Envelope]);
    let opts = ImapMessageFetchOptions {
        uid: true,
        modifiers: Vec::new(),
    };

    let fetch = imap_message_fetch_first(io, handle, uid, items, opts);
    let items = session.run(fetch).await?;

    Ok(summarize(items.into_inner()))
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
        Err(ParseError::RelativeUrlWithoutBase) => Ok(Url::parse(&format!("imaps://{server}"))?),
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
    use std::{collections::VecDeque, pin::pin};

    use anyhow::Error;
    use io_free::{
        buffer::{Handle, ReadBuffer},
        pump::{Pump, PumpState},
    };
    use io_imap::{
        coroutine::{IMAP_TAG_LEN, Imap, ImapOutput, ImapYield},
        types::envelope::Envelope,
    };
    use io_net::{NetAnswer, NetOutput, NetYield};
    use io_pim::sasl::PimSasl;
    use pimalaya_cli::error::{ErrorReport, with_code};
    use serde_json::to_value;
    use toml::from_str;

    use crate::{error::code, imap::*};

    /// Runs `coroutine` by hand, as a host would: the tags drawn `A1`,
    /// `A2` and so on, each read answered with the next of `replies`, then
    /// with the end of the stream. Its output and what it wrote.
    fn pump<F: Future>(coroutine: F, replies: Vec<&'static [u8]>) -> (F::Output, String) {
        let mut replies = VecDeque::from(replies);
        let mut written = Vec::new();
        let mut tags = 0u64;
        let coroutine = pin!(coroutine);
        let mut buffer = ReadBuffer::new(1024, 64 * 1024);
        let mut pump = Pump::<Imap, _, _>::new(coroutine, &mut buffer);

        loop {
            let (request, mut answer) = match pump.resume() {
                PumpState::Yielded { request, answer } => (request, answer),
                PumpState::Complete(output) => {
                    break (output, String::from_utf8(written).unwrap());
                }
            };

            match request {
                ImapYield::Random(len) if len == IMAP_TAG_LEN => {
                    tags += 1;
                    let bytes = Ok(tags.to_be_bytes().to_vec());
                    answer.reply(ImapOutput::Random(bytes));
                }
                ImapYield::Random(len) => {
                    let bytes = Ok((0..len).map(|n| n as u8).collect());
                    answer.reply(ImapOutput::Random(bytes));
                }
                ImapYield::Net(NetYield::Write(params)) => {
                    written.extend_from_slice(&params.bytes);
                    answer.reply(ImapOutput::Net(NetOutput::Write(Ok(()))));
                }
                ImapYield::Net(NetYield::Read(params)) => match replies.pop_front() {
                    Some(chunk) => {
                        let spare = answer.spare(params.handle).expect("read buffer full");
                        spare[..chunk.len()].copy_from_slice(chunk);
                        answer.filled(params.handle, chunk.len());
                    }
                    None => answer.filled(params.handle, 0),
                },
                ImapYield::Net(_) => panic!("unexpected network request"),
            }
        }
    }

    /// The failure of an EXAMINE of INBOX the server refused with
    /// `refusal`, as io-imap's client gives it.
    fn refused(refusal: &'static [u8]) -> Error {
        let io = Io::<Imap>::new();
        let examine = imap_mailbox_examine(io, Handle(0), Mailbox::Inbox, Default::default());
        let (examined, _) = pump(examine, vec![refusal]);
        let err = examined.expect_err("the examine failed");

        Error::from(ImapClientError::from(err)).context("Cannot resolve the envelope")
    }

    /// The failure carries the code, and so does the failure object a
    /// command failing with it prints.
    #[test]
    fn a_refusal_naming_noperm_is_permission_denied() {
        let err = refused(b"A1 NO [NOPERM] refused\r\n");
        assert_eq!(Some(ErrorCode::PermissionDenied), code(&err), "{err:#}");

        let report = ErrorReport::<ErrorCode>::from(with_code(err, code));
        let report = to_value(&report).unwrap();
        assert_eq!("permission-denied", report["code"], "{report}");
    }

    /// A mailbox the server says does not exist is the mailbox not
    /// found.
    #[test]
    fn a_refusal_naming_nonexistent_is_mailbox_not_found() {
        let err = refused(b"A1 NO [NONEXISTENT] no such mailbox\r\n");
        assert_eq!(Some(ErrorCode::MailboxNotFound), code(&err), "{err:#}");
    }

    #[test]
    fn a_refusal_naming_overquota_is_quota_exceeded() {
        let err = refused(b"A1 NO [OVERQUOTA] refused\r\n");
        assert_eq!(Some(ErrorCode::QuotaExceeded), code(&err), "{err:#}");
    }

    /// A refusal naming no code carillon knows carries none.
    #[test]
    fn a_refusal_naming_another_code_carries_none() {
        let err = refused(b"A1 NO [ALERT] go away\r\n");
        assert_eq!(None, code(&err), "{err:#}");
    }

    /// A mailbox named by its role is the one the watch watches, the
    /// mailbox the listing gives that role, so its messages have an
    /// envelope.
    #[test]
    fn an_envelope_is_read_in_the_mailbox_of_a_role() {
        let config = "mailbox = \"Sent\"\nserver = \"imap://localhost\"\n";
        let (binding, _) = binding(&from_str(config).unwrap()).unwrap();
        let mut session = ImapSession::new(Handle(0));
        let uid = NonZeroU32::new(7).unwrap();

        let replies: Vec<&[u8]> = vec![
            b"* LIST (\\Sent) \"/\" \"Sent Items\"\r\nA1 OK LIST completed\r\n",
            b"* 1 EXISTS\r\nA2 OK [READ-ONLY] EXAMINE completed\r\n",
            b"* 1 FETCH (UID 7 ENVELOPE (NIL \"hi\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n\
              A3 OK FETCH completed\r\n",
        ];
        let read = envelope(Io::<Imap>::new(), &binding, &mut session, "Sent", uid);
        let (read, written) = pump(read, replies);

        assert_eq!(Some("hi"), read.unwrap().subject.as_deref());
        assert!(
            written.contains("A2 EXAMINE \"Sent Items\"\r\n"),
            "{written}"
        );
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
    /// them, `$flag` reading `Seen` rather than `\Seen`, as io-imap's
    /// binding spells them.
    #[test]
    fn a_flag_change_is_reported_under_the_shared_names() {
        let raws = [
            "\\Seen",
            "\\Answered",
            "\\Flagged",
            "\\Deleted",
            "\\Draft",
            "$Forwarded",
            "$Junk",
        ];
        let flags = raws.map(PimFlag::from_raw).to_vec();
        let change = PimChange::FlagsAdded {
            id: String::from("7"),
            flags,
        };

        let named: BTreeSet<String> = translate(change)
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

    /// A block's SASL secret reaches the binding and its IDLE timeout the
    /// watch, and a mechanism over a socket naming no host is refused as
    /// before.
    #[test]
    fn a_block_translates_into_the_binding() {
        let config: ImapConfig = from_str(
            "mailbox = \"INBOX\"\nserver = \"imap://localhost:1143\"\n\
             sasl.plain.authcid = \"alice\"\nsasl.plain.passwd.raw = \"secret\"\n\
             watch.idle.timeout = \"5m\"\n",
        )
        .unwrap();
        let (translated, secret) = binding(&config).unwrap();
        assert!(matches!(secret, Some(Secret::Raw(_))));
        assert_eq!(Some(Duration::from_secs(300)), idle_timeout(&config));
        assert!(
            matches!(translated.sasl, Some(PimSasl::Plain { ref authcid, .. }) if authcid == "alice")
        );

        let config: ImapConfig = from_str(
            "mailbox = \"INBOX\"\nserver = \"unix:///run/imap.sock\"\n\
             sasl.plain.authcid = \"alice\"\nsasl.plain.passwd.raw = \"secret\"\n",
        )
        .unwrap();
        let Err(err) = binding(&config) else {
            panic!("a mechanism over a socket was translated");
        };
        let err = err.to_string();
        assert!(err.contains("Cannot derive host"), "{err}");
    }
}
