//! # JMAP
//!
//! The JMAP backend: the binding a `jmap` block translates into, the
//! watch of the domains it configures, and the envelope resolution a hook
//! may ask for.
//!
//! The watch is io-pim's `pim_watch` over io-jmap's binding, which holds
//! the session's Event Source, or polls, and emits the changes of each
//! collection keyed by JMAP id: a mailbox, an addressbook, a calendar, all
//! on one session, each read through its type's `/changes`, an expired
//! state listed again and diffed. It owns the reconnection: a stale
//! session is renewed silently, a lost one opened again after a doubling
//! delay, what the watch knew handed to the next one, which reports what
//! moved meanwhile. This module runs it on an [`App`] of its own, each
//! event the app's events module hands over translated as it comes, so
//! carillon owns no watcher.
//!
//! A change names an id, never a subject, so [`Resolver`] reads the
//! envelope on a second session, an app of its own.

use std::{
    collections::BTreeSet,
    mem,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow};
use io_http::layer::HttpLayer;
use io_jmap::{
    client::{JmapRun, error::JmapClientError},
    pim::{JmapPimAuth, JmapPimConfig, watch::JmapPimWatchState},
    rfc8620::{
        JMAP_CORE_CAPABILITY, event_source::subscribe::JmapEventSourceError, request::JmapRequest,
        send::JmapSendError, session_get::JmapSessionGetError,
    },
    rfc8621::email::{JmapEmail, JmapEmailProperty, get::JmapEmailGetOptions},
};
use io_pim::{
    capability::PimDomain,
    endpoint::{PimEndpoint, PimMemo},
    mail::flag::PimFlag,
    run::PimRun,
    watch::{
        PimChange, PimEvent, PimWatchCollection, PimWatchOptions, PimWatchParams, PimWatchSession,
    },
};
use log::debug;
use pimalaya_config::secret::{Secret, SecretResolver};
use serde_json::json;
use url::Url;

use crate::{
    app::{App, AppView},
    config::{
        jmap::{JmapAuthConfig, JmapConfig, JmapWatchConfig, PushWatchConfig},
        parse_url,
    },
    endpoint::{EndpointHost, FreshEndpoint, resolved, retried_once},
    error::{self, ErrorCode},
    event::{ItemSummary, WatchDomain, WatchEvent},
};

/// How long the watch waits between two polls.
const POLL_INTERVAL: Duration = Duration::from_secs(30);
/// How long a request may go unanswered before it fails.
const REQUEST_SILENCE: Duration = Duration::from_secs(5);
/// How many pings an event stream may miss, nothing read, before it is
/// taken for dead and opened again.
const PINGS_MISSED: u32 = 3;

/// Carillon's host serving JMAP.
pub type JmapHost = EndpointHost<JmapPimConfig>;

/// What the watch reports beside its changes.
pub struct JmapWatchReport<O, L, E> {
    /// Called once each session's collections are read, right before its
    /// first wait, but not for a session renewed silently.
    pub on_open: O,
    /// Called with the failure of each session lost, the watch opening
    /// another after a delay.
    pub on_lost: L,
    /// Called with each change.
    pub on_event: E,
}

/// The view a JMAP session opens a connection with: the backend's TLS
/// and proxy, the proxy password resolved through `resolver`, each read
/// looking at `shutdown` and waiting `silence` at most, which bounds a
/// request against a server that stopped answering, and so how long a
/// Ctrl+C waits.
fn view(
    config: &JmapConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
    silence: Option<Duration>,
) -> Result<AppView> {
    let proxy = config.proxy.as_ref();
    AppView::new(&config.tls, proxy, resolver, shutdown, silence)
}

/// The binding of a `jmap` block and the secret its header is built from.
pub fn binding(config: &JmapConfig) -> Result<(JmapPimConfig, Secret)> {
    let (auth, secret) = match &config.auth {
        JmapAuthConfig::Header(token) => (JmapPimAuth::Header, token),
        JmapAuthConfig::Bearer { token } => (JmapPimAuth::Bearer, token),
        JmapAuthConfig::Basic { username, password } => {
            let username = username.clone();
            (JmapPimAuth::Basic { username }, password)
        }
    };

    let binding = JmapPimConfig {
        server: parse_server(&config.server)?,
        alpn: config
            .alpn
            .clone()
            .unwrap_or_else(|| HttpLayer::default().alpn),
        auth,
        identity_id: None,
        drafts_mailbox_id: None,
        sent_mailbox_id: None,
        profile: Default::default(),
    };

    Ok((binding, secret.clone()))
}

/// Opens a session, asks an echo (RFC 8620 §4) of the API it names, one
/// out of reach failing every watch, and drops it, which is what `account
/// check` needs.
///
/// The credential is resolved through `resolver`, so a caller opening
/// several backends of one account spawns each distinct credential
/// command once.
pub fn probe(config: &JmapConfig, resolver: &mut SecretResolver) -> Result<()> {
    let echo = JmapRequest {
        using: vec![String::from(JMAP_CORE_CAPABILITY)],
        method_calls: vec![(String::from("Core/echo"), json!({}), String::from("c0"))],
        created_ids: None,
    };

    let mut host = connect(config, resolver, &Arc::default())?;
    host.forget_silence();
    let echoed = host.with(|app, session| app.jmap_raw(session, echo));
    echoed.map_err(|err| host.silenced(err.into()))?;

    Ok(())
}

/// Opens a session against the configured server on an app of its own,
/// its reads looking at `shutdown` and waiting [`REQUEST_SILENCE`] at
/// most, its credential, then its proxy password, resolved through
/// `resolver`.
fn connect(
    config: &JmapConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<JmapHost> {
    let (binding, secret) = binding(config)?;
    let endpoint = PimEndpoint::new(binding, resolved(Some(secret), resolver)?);
    let silence = Some(REQUEST_SILENCE);
    let app = App::from_view(view(config, resolver, shutdown, silence)?);
    EndpointHost::open(app, endpoint)
}

/// Parses a JMAP server string into a URL.
///
/// A bare authority is discovered through `GET /.well-known/jmap`, a full
/// URL points straight at the session endpoint. A host that is not ASCII is
/// refused, naming its Punycode form ([`parse_url`]).
pub fn parse_server(server: &str) -> Result<Url> {
    match Url::parse(server) {
        Ok(url) => Ok(url),
        Err(url::ParseError::RelativeUrlWithoutBase) => parse_url(&format!("https://{server}")),
        Err(_) => parse_url(server),
    }
}

/// The interval a polling watch reads at, the config's or
/// [`POLL_INTERVAL`]; `None` for a watch over the event stream.
pub fn poll_interval(config: &JmapConfig) -> Option<Duration> {
    match &config.watch {
        Some(JmapWatchConfig::Poll(poll)) => Some(poll.interval().unwrap_or(POLL_INTERVAL)),
        _ => None,
    }
}

/// How often the event stream is asked to ping.
fn ping(config: &JmapConfig) -> Duration {
    match &config.watch {
        Some(JmapWatchConfig::Push(push)) => push.ping,
        _ => PushWatchConfig::default().ping,
    }
}

/// How long a read of a watch over the event stream may wait: three of
/// its pings, never less than a request may, for ever when it asks none.
///
/// The stream and the requests share the session's reads, so a request
/// the server stops answering waits as long.
fn stream_silence(ping: Duration) -> Option<Duration> {
    if ping.is_zero() {
        return None;
    }

    Some((ping * PINGS_MISSED).max(REQUEST_SILENCE))
}

/// The domain of io-pim a collection of `domain` belongs to.
fn pim_domain(domain: WatchDomain) -> PimDomain {
    match domain {
        WatchDomain::Message => PimDomain::Mail,
        WatchDomain::Card => PimDomain::Contact,
        WatchDomain::Event | WatchDomain::Task => PimDomain::Calendar,
    }
}

/// The domain of carillon a collection of io-pim's belongs to.
fn watch_domain(domain: PimDomain) -> WatchDomain {
    match domain {
        PimDomain::Mail => WatchDomain::Message,
        PimDomain::Contact => WatchDomain::Card,
        PimDomain::Calendar => WatchDomain::Event,
    }
}

/// Watches every collection of `config` until `shutdown` is set, over one
/// event stream, or re-reading them on the interval of a polling block.
///
/// The watch runs on this thread, its reads waking each second to look at
/// the shutdown, and each event it emits reaches `report` before it reads
/// on. A session lost while shutting down is no news and is not reported.
///
/// What the watch knows of the collections lives as long as this call: a
/// session lost keeps it for the next one, and a collection recreated
/// meanwhile is taken as a new baseline silently.
///
/// The watch reconnects by itself, each session resolving its credential
/// and its proxy password again, one gone stale between two reads renewed
/// without a report; it returns once `shutdown` ends it, or
/// with the failure it cannot try again (a session without an event
/// stream and no poll asked).
pub fn watch(
    config: &JmapConfig,
    shutdown: &Arc<AtomicBool>,
    opts: PimWatchOptions,
    report: JmapWatchReport<
        impl FnMut(),
        impl FnMut(anyhow::Error),
        impl FnMut(WatchEvent, Option<ItemSummary>),
    >,
) -> Result<()> {
    let JmapWatchReport {
        mut on_open,
        mut on_lost,
        mut on_event,
    } = report;

    let poll = poll_interval(config);
    let ping = ping(config);
    let silence = match poll {
        Some(_) => Some(REQUEST_SILENCE),
        None => stream_silence(ping),
    };

    let (binding, secret) = binding(config)?;
    let mut endpoint = FreshEndpoint(PimEndpoint::new(binding, Some(secret)));
    let resolver = &mut SecretResolver::new();
    let mut app = App::from_view(view(config, resolver, shutdown, silence)?);

    let renewed = config.clone();
    let renewing = shutdown.clone();
    app.modules.net.renew(Box::new(move || {
        let view = view(&renewed, &mut SecretResolver::new(), &renewing, silence)?;
        Ok(view.net)
    }));

    let watching = shutdown.clone();
    let mut opened = false;
    app.modules.events.sink = Some(Box::new(move |event| match event {
        PimEvent::Session(PimWatchSession::Opened) => {
            debug!("jmap session opened");
            opened = true;
        }
        PimEvent::Session(PimWatchSession::Watching) => match mem::take(&mut opened) {
            true => on_open(),
            false => debug!("jmap session renewed"),
        },
        PimEvent::Session(PimWatchSession::Lost { error, retry }) => {
            match watching.load(Ordering::SeqCst) {
                true => debug!("jmap session ended while shutting down: {error}"),
                false => on_lost(error::pim(error).context("jmap watch failed")),
            }

            debug!("reopening the jmap session in {retry:?}");
        }
        PimEvent::Changes(batch) => {
            let domain = watch_domain(batch.domain);

            for event in batch
                .changes
                .into_iter()
                .flat_map(|change| translate(domain, change))
            {
                on_event(event, None);
            }
        }
    }));

    let collections = config.collections().into_iter();
    let collections = collections.map(|(domain, collection)| PimWatchCollection {
        domain: pim_domain(domain),
        name: collection.value,
    });
    let collections = Vec::from_iter(collections);
    let params = PimWatchParams {
        collections: &collections,
        poll,
        idle: Some(ping),
    };

    let mut cursor: Option<JmapPimWatchState> = None;
    let watched = app.watch(
        &mut endpoint,
        &mut PimMemo::new(),
        &params,
        &mut cursor,
        opts,
    );
    watched.map_err(error::pim)
}

/// Maps one change of a collection of `domain` onto carillon's
/// vocabulary.
///
/// A flag change names every keyword that moved at once, and a hook fires
/// for one flag, so a change of several becomes several events.
fn translate(domain: WatchDomain, change: PimChange) -> Vec<WatchEvent> {
    match change {
        PimChange::Added(id) => vec![WatchEvent::ItemAdded { domain, id }],
        PimChange::Removed(id) => vec![WatchEvent::ItemRemoved { domain, id }],
        PimChange::Edited(id) => vec![WatchEvent::ItemChanged { domain, id }],
        PimChange::FlagsAdded { id, flags } => render_keywords(&flags)
            .into_iter()
            .map(|flag| WatchEvent::FlagAdded {
                domain,
                id: id.clone(),
                flag,
            })
            .collect(),
        PimChange::FlagsRemoved { id, flags } => render_keywords(&flags)
            .into_iter()
            .map(|flag| WatchEvent::FlagRemoved {
                domain,
                id: id.clone(),
                flag,
            })
            .collect(),
    }
}

/// Renders JMAP keywords under the names a hook filter matches, so a
/// filter written for IMAP fires here too; other keywords stay as sent.
fn render_keywords(flags: &[PimFlag]) -> BTreeSet<String> {
    flags
        .iter()
        .map(|flag| match flag.raw.as_str() {
            "$seen" => String::from("Seen"),
            "$flagged" => String::from("Flagged"),
            "$answered" => String::from("Answered"),
            "$draft" => String::from("Draft"),
            "$forwarded" => String::from("Passed"),
            keyword => keyword.to_string(),
        })
        .collect()
}

/// A second session, opened lazily, turning an email id into the
/// envelope a notification wants.
///
/// The watch's session is busy holding the event stream or sleeping, so
/// resolving rides its own, an app of its own, its credential and proxy
/// password resolved for it, opened on the first arrival a hook asks
/// about, its reads looking at the shutdown flag and failing after
/// [`REQUEST_SILENCE`] of silence.
pub struct Resolver<'a> {
    config: &'a JmapConfig,
    shutdown: &'a Arc<AtomicBool>,
    opened: Option<JmapHost>,
}

impl<'a> Resolver<'a> {
    /// A resolver for `config`, nothing opened yet.
    pub fn new(config: &'a JmapConfig, shutdown: &'a Arc<AtomicBool>) -> Self {
        Self {
            config,
            shutdown,
            opened: None,
        }
    }

    /// Reads the envelope of the email `id`, reconnecting once when the
    /// session turns out to be dead, and drops a session a read failed
    /// on ([`retried_once`]).
    pub fn summary(&mut self, id: &str) -> Result<ItemSummary> {
        let config = self.config;
        let shutdown = self.shutdown;
        let open = || connect(config, &mut SecretResolver::new(), shutdown);

        retried_once(&mut self.opened, shutdown, open, |host| {
            host.forget_silence();
            let ids = vec![id.to_string()];
            let got = host.with(|app, session| app.jmap_email_get(session, ids, get_options()));
            let got = got.map_err(|err| host.silenced(err.into()))?;
            let email = got.emails.first();
            email
                .map(summarize)
                .ok_or_else(|| anyhow!("Email `{id}` not found"))
        })
    }
}

/// The `Email/get` properties an envelope is read from.
fn get_options() -> JmapEmailGetOptions {
    let properties = vec![
        JmapEmailProperty::Id,
        JmapEmailProperty::Subject,
        JmapEmailProperty::ReceivedAt,
        JmapEmailProperty::From,
        JmapEmailProperty::To,
    ];

    JmapEmailGetOptions {
        properties: Some(properties),
        ..Default::default()
    }
}

/// Folds an `Email/get` result into what an arrival hook templates on.
fn summarize(email: &JmapEmail) -> ItemSummary {
    let mut summary = ItemSummary {
        subject: email.subject.clone(),
        date: email.received_at.clone(),
        ..Default::default()
    };

    if let Some(from) = email.from.as_ref().and_then(|from| from.first()) {
        summary.from_name = from.name.clone();
        summary.from_addr = Some(from.email.clone());
    }

    if let Some(to) = email.to.as_ref().and_then(|to| to.first()) {
        summary.to_name = to.name.clone();
        summary.to_addr = Some(to.email.clone());
    }

    summary
}

/// The code of a JMAP refusal in an error chain, read from the HTTP status
/// the session, a method call or the event source was answered with: a
/// 403 is `permission-denied`, a 429 `rate-limited`, a 507
/// `quota-exceeded`. Carillon only reads, so no `SetError` arises.
pub(crate) fn refusal_code(cause: &(dyn std::error::Error + 'static)) -> Option<ErrorCode> {
    let status = match cause.downcast_ref::<JmapClientError>() {
        Some(JmapClientError::Send(err)) => send_status(err)?,
        Some(JmapClientError::SessionGet(JmapSessionGetError::HttpStatus(status))) => *status,
        Some(JmapClientError::EventSource(JmapEventSourceError::HttpStatus(status))) => *status,
        Some(_) => return None,
        None => send_status(cause.downcast_ref::<JmapSendError>()?)?,
    };

    match status {
        403 => Some(ErrorCode::PermissionDenied),
        429 => Some(ErrorCode::RateLimited),
        507 => Some(ErrorCode::QuotaExceeded),
        _ => None,
    }
}

/// The HTTP status a JMAP request was refused with.
fn send_status(err: &JmapSendError) -> Option<u16> {
    match err {
        JmapSendError::HttpStatus(status) | JmapSendError::Request { status, .. } => Some(*status),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Error;
    use io_jmap::rfc8621::email::JmapEmailAddress;
    use toml::from_str;

    use crate::{error::code, jmap::*};

    /// The envelope a hook templates against is folded from the
    /// `Email/get` the resolver reads.
    #[test]
    fn an_envelope_is_read_from_an_email() {
        let email = JmapEmail {
            id: Some(String::from("M1")),
            subject: Some(String::from("Investment Funding")),
            received_at: Some(String::from("2026-08-22T12:58:23Z")),
            from: Some(vec![JmapEmailAddress {
                name: Some(String::from("Robert Daniels")),
                email: String::from("robert@example.org"),
            }]),
            to: Some(vec![JmapEmailAddress {
                name: None,
                email: String::from("alice@example.org"),
            }]),
            ..Default::default()
        };

        let summary = summarize(&email);
        assert_eq!(Some(String::from("Investment Funding")), summary.subject);
        assert_eq!(Some(String::from("2026-08-22T12:58:23Z")), summary.date);
        assert_eq!(Some(String::from("Robert Daniels")), summary.from_name);
        assert_eq!(Some(String::from("robert@example.org")), summary.from_addr);
        assert_eq!(None, summary.to_name);
        assert_eq!(Some(String::from("alice@example.org")), summary.to_addr);
    }

    /// Keywords are reported under the shared names, one event each, any
    /// other keyword as the server sent it, `$deleted` included.
    #[test]
    fn a_keyword_change_is_reported_under_the_shared_names() {
        let flags = ["$seen", "$forwarded", "$deleted", "$junk"].map(PimFlag::from_raw);
        let change = PimChange::FlagsAdded {
            id: String::from("M1"),
            flags: flags.to_vec(),
        };
        let added = translate(WatchDomain::Message, change);
        let added = added.iter().map(|event| match event {
            WatchEvent::FlagAdded { flag, .. } => flag.as_str(),
            event => panic!("unexpected {event:?}"),
        });

        assert_eq!(
            ["$deleted", "$junk", "Passed", "Seen"],
            Vec::from_iter(added)[..]
        );
    }

    /// A change of a card is reported in the domain it was watched in.
    #[test]
    fn a_change_carries_the_domain_watched() {
        let changed = translate(WatchDomain::Card, PimChange::Edited(String::from("C1")));
        let expected = WatchEvent::ItemChanged {
            domain: WatchDomain::Card,
            id: String::from("C1"),
        };

        assert_eq!(vec![expected], changed);
        assert_eq!(PimDomain::Contact, pim_domain(WatchDomain::Card));
        assert_eq!(PimDomain::Calendar, pim_domain(WatchDomain::Event));
    }

    /// A stream pinging slower than a request may stay silent waits its
    /// own three pings, one pinging faster a request's silence, and one
    /// asking no ping waits for ever.
    #[test]
    fn a_stream_waits_three_pings_or_a_request_s_silence() {
        let silence = stream_silence(Duration::from_secs(30));

        assert_eq!(Some(Duration::from_secs(90)), silence);
        assert_eq!(
            Some(REQUEST_SILENCE),
            stream_silence(Duration::from_secs(1))
        );
        assert_eq!(None, stream_silence(Duration::ZERO));
    }

    /// A polling block reads at its interval, or the default; a pushing
    /// one polls not.
    #[test]
    fn a_polling_block_reads_at_its_interval() {
        let block = |watch: &str| {
            let toml =
                format!("server = \"x\"\nauth.header.raw = \"t\"\nmailbox = \"INBOX\"\n{watch}");
            from_str::<JmapConfig>(&toml).unwrap()
        };

        let polled = block("watch.poll.interval = 7");
        assert_eq!(Some(Duration::from_secs(7)), poll_interval(&polled));
        assert_eq!(
            Some(POLL_INTERVAL),
            poll_interval(&block("watch.poll = {}"))
        );
        assert_eq!(None, poll_interval(&block("watch.push.ping = 9")));
        assert_eq!(Duration::from_secs(9), ping(&block("watch.push.ping = 9")));
        assert_eq!(Duration::from_secs(30), ping(&block("")));
    }

    /// A session, a method call or an event stream refused with a 403 is
    /// the permission denied, a 429 rate limited, a 507 the quota exceeded,
    /// as io-jmap reports each refusal.
    #[test]
    fn a_session_refused_with_403_or_429_carries_its_code() {
        let session = |status| {
            Error::from(JmapClientError::SessionGet(
                JmapSessionGetError::HttpStatus(status),
            ))
        };
        let stream = |status| {
            Error::from(JmapClientError::EventSource(
                JmapEventSourceError::HttpStatus(status),
            ))
        };

        assert_eq!(Some(ErrorCode::PermissionDenied), code(&session(403)));
        assert_eq!(Some(ErrorCode::RateLimited), code(&session(429)));
        assert_eq!(Some(ErrorCode::QuotaExceeded), code(&stream(507)));
        assert_eq!(None, code(&session(404)));
    }
}
