//! # JMAP
//!
//! The JMAP backend: session opening, authentication and the watch of
//! every domain the account configures.
//!
//! Each domain is a [`Watched`] collection: a mailbox read through
//! `Email/changes` (RFC 8621), an addressbook through
//! `ContactCard/changes` (RFC 9610), a calendar through
//! `CalendarEvent/changes` (JMAP for Calendars). A round asks each what
//! moved and resolves the ids it names through the matching `/get`,
//! keeping the ones inside the watched collection. All of them share one
//! session and one connection, and the push subscription (RFC 8620 §7.2)
//! is one stream covering every type, which only replaces the interval
//! with a wake-up.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use io_free::run::Run;
use io_http::coroutine::HttpSendError;
use io_jmap::{
    calendars::calendar_event::{
        get::JmapCalendarEventGetOptions,
        query::{JmapCalendarEventFilter, JmapCalendarEventQueryOptions},
    },
    client::{JmapClientState, JmapRun, error::JmapClientError},
    rfc8620::{
        changes::JmapChangesOutput,
        error::JmapMethodError,
        event_source::{
            JmapCloseAfter, JmapStateChange,
            subscribe::{JmapEventSourceError, JmapEventSourceEvent, JmapEventSourceOptions},
        },
        send::JmapSendError,
        session_get::JmapSessionGetError,
    },
    rfc8621::{
        email::{
            JmapEmail, JmapEmailProperty,
            get::JmapEmailGetOptions,
            query::{JmapEmailFilter, JmapEmailQueryOptions},
        },
        mailbox::JmapMailboxRole,
    },
    rfc9610::contact_card::{
        get::JmapContactCardGetOptions,
        query::{JmapContactCardFilter, JmapContactCardQueryOptions},
    },
};
use log::{debug, trace, warn};
use pimalaya_config::secret::{Secret, SecretResolver};
use secrecy::{ExposeSecret, SecretString};
use url::Url;

use crate::{
    app::{App, AppView},
    config::{
        jmap::{JmapAuthConfig, JmapConfig},
        parse_url,
    },
    error::{self, ErrorCode},
    event::{ItemSummary, WatchDomain, WatchEvent},
    http::HttpHost,
    poll,
};

/// How long the watch waits between two polls.
const POLL_INTERVAL: Duration = Duration::from_secs(30);
/// How long a request may go unanswered before it fails.
const REQUEST_SILENCE: Duration = Duration::from_secs(5);
/// How many items one baseline page or one `/get` asks for, at most.
const PAGE: u64 = 500;
/// How many times a baseline is listed before a collection that keeps
/// moving under it fails the session.
const LISTINGS: usize = 3;
/// How many pings an event stream may miss, nothing read, before it is taken
/// for dead and opened again.
const PINGS_MISSED: u64 = 3;

/// Carillon's HTTP host serving JMAP.
pub type JmapHost<'a> = HttpHost<'a, JmapClientState>;

/// The view a JMAP session opens its connections with: the backend's TLS
/// and proxy, the proxy password resolved through `resolver`, each read
/// looking at `shutdown` and waiting [`REQUEST_SILENCE`] at most, which
/// bounds a poll against a server that stopped answering, and so how long
/// a Ctrl+C waits.
fn view(
    config: &JmapConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<AppView> {
    let proxy = config.proxy.as_ref();
    AppView::new(
        &config.tls,
        proxy,
        resolver,
        shutdown,
        Some(REQUEST_SILENCE),
    )
}

/// Opens a session and drops it, which is what `account check` needs,
/// resolving its credential through `resolver`, so a caller opening
/// several backends of one account spawns each distinct credential
/// command once.
pub fn probe(config: &JmapConfig, resolver: &mut SecretResolver) -> Result<()> {
    let view = view(config, resolver, &Arc::default())?;
    connect(&view, config, resolver)?;
    Ok(())
}

/// Opens a session against the configured server on an app built from
/// `view`, its credential resolved through `resolver`.
fn connect<'a>(
    view: &'a AppView,
    config: &JmapConfig,
    resolver: &mut SecretResolver,
) -> Result<JmapHost<'a>> {
    let url = parse_server(&config.server)?;
    let mut app = App::from_view(view);
    let http_auth = http_auth(&config.auth, |secret| {
        Ok(app.run(|io| resolver.resolve(io, secret))?)
    })?;

    let mut session = JmapClientState::new(http_auth);

    if let Some(alpn) = &config.alpn {
        session.http.alpn = alpn.clone();
    }

    let mut host = HttpHost { app, session };

    if let Err(err) = host.app.jmap_session_get(&mut host.session, &url) {
        return Err(host.silenced(err.into()));
    }

    Ok(host)
}

/// Renders the configuration as the `Authorization` header value io-jmap
/// presents on every request, each secret's value answered by `resolve`.
pub fn http_auth(
    config: &JmapAuthConfig,
    mut resolve: impl FnMut(&Secret) -> Result<SecretString>,
) -> Result<SecretString> {
    Ok(match config {
        JmapAuthConfig::Header(token) => resolve(token)?,
        JmapAuthConfig::Bearer { token } => {
            let token = resolve(token)?;
            format!("Bearer {}", token.expose_secret()).into()
        }
        JmapAuthConfig::Basic { username, password } => {
            let credentials = format!("{username}:{}", resolve(password)?.expose_secret());
            let encoded = BASE64_STANDARD.encode(credentials.into_bytes());
            format!("Basic {encoded}").into()
        }
    })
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

/// Watches every configured collection by polling, until `shutdown` is
/// set.
///
/// Every round asks each domain's `/changes` what moved since the state
/// it last saw; a round that finds the states unmoved costs one request
/// per domain.
///
/// `on_open` is called once the session is up and its collections read,
/// right before the first wait.
pub fn watch_poll(
    config: &JmapConfig,
    interval: Option<Duration>,
    resolve: bool,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let interval = interval.unwrap_or(POLL_INTERVAL);
    let resolver = &mut SecretResolver::new();
    let view = view(config, resolver, shutdown)?;
    let (mut client, mut watched) = arm(&view, config, resolver)?;
    on_open();

    while !shutdown.load(Ordering::SeqCst) {
        if !poll::sleep(interval, shutdown) {
            break;
        }

        rounds(
            &mut client,
            &view,
            config,
            &mut watched,
            resolve,
            &mut on_event,
        )?;
    }

    Ok(())
}

/// Watches every configured collection over one EventSource stream, until
/// `shutdown` is set.
///
/// The stream is held until it pushes a state the watch does not already
/// hold, then dropped for a round, which leaves the loop looking like an
/// IMAP IDLE. It holds its own connection, the client's being the
/// round's.
///
/// `on_open` is called once the session is up and its collections read,
/// right before the first wait.
pub fn watch_push(
    config: &JmapConfig,
    ping: u64,
    resolve: bool,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let resolver = &mut SecretResolver::new();
    let view = view(config, resolver, shutdown)?;
    let (mut client, mut watched) = arm(&view, config, resolver)?;
    on_open();
    let mut last_event_id = None;

    while !shutdown.load(Ordering::SeqCst) {
        let news = subscribe(&view, config, &watched, ping, &mut last_event_id)?;

        if !news {
            continue;
        }

        rounds(
            &mut client,
            &view,
            config,
            &mut watched,
            resolve,
            &mut on_event,
        )?;
    }

    Ok(())
}

/// Opens the session on an app built from `view`, its credential
/// resolved through `resolver`, and reads every configured collection as
/// it stands.
fn arm<'a>(
    view: &'a AppView,
    config: &JmapConfig,
    resolver: &mut SecretResolver,
) -> Result<(JmapHost<'a>, Vec<Watched>)> {
    let mut client = connect(view, config, resolver)?;
    let mut watched = Vec::new();

    for (domain, collection) in config.collections() {
        client.forget_silence();
        let armed = Watched::arm(&mut client, domain, collection.value);
        watched.push(armed.map_err(|err| client.silenced(err))?);
    }

    Ok((client, watched))
}

/// Runs one round per watched collection, each retried once on a fresh
/// session ([`poll::retried`]) of `view`, its credential resolved again.
fn rounds<'a>(
    client: &mut JmapHost<'a>,
    view: &'a AppView,
    config: &JmapConfig,
    watched: &mut [Watched],
    resolve: bool,
    on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    for watched in watched {
        poll::retried(
            client,
            &view.shutdown,
            || connect(view, config, &mut SecretResolver::new()),
            |client| {
                client.forget_silence();
                let round = watched.round(client, resolve, on_event);
                round.map_err(|err| client.silenced(err))
            },
        )?;
    }

    Ok(())
}

/// One collection the watch holds a picture of, in one domain.
struct Watched {
    /// What the collection holds, which picks the methods it is read
    /// through and names the events it reports.
    domain: WatchDomain,
    /// The id of the collection, which every call speaks.
    id: String,
    /// What the collection holds, as of `state`.
    known: Known,
    /// The state the next `/changes` reads from.
    state: String,
}

/// What a round reads of one item, whatever its domain.
#[derive(Debug, Default)]
struct Member {
    /// The item's id.
    id: String,
    /// Whether the item belongs to the watched collection.
    inside: bool,
    /// The item's keywords, under the names a hook filter matches. Only
    /// mail has any.
    keywords: BTreeSet<String>,
    /// The envelope an arrival hook templates on, when one was asked for.
    summary: Option<ItemSummary>,
}

impl Watched {
    /// Resolves `name` into its collection and reads what it holds, which
    /// is what a later change is a change against.
    ///
    /// The state is read before the listing, so an item moving meanwhile is
    /// reported by the first round rather than lost between the two.
    fn arm(client: &mut JmapHost, domain: WatchDomain, name: &str) -> Result<Self> {
        let id = match domain {
            WatchDomain::Message => resolve_mailbox(client, name)?,
            WatchDomain::Card => resolve_addressbook(client, name)?,
            WatchDomain::Event => resolve_calendar(client, name)?,
            WatchDomain::Task => unreachable!("JMAP has no task type"),
        };

        let mut watched = Self {
            domain,
            id,
            known: Known::new(),
            state: String::new(),
        };

        watched.state = watched.current_state(client)?;
        watched.known = watched.list(client)?;

        debug!(
            "watching jmap {} `{name}` with {} items",
            domain.collection_name(),
            watched.known.len()
        );

        Ok(watched)
    }

    /// Reads the state this domain stands at, through a `/get` naming no
    /// id.
    fn current_state(&self, client: &mut JmapHost) -> Result<String> {
        Ok(match self.domain {
            WatchDomain::Message => {
                client
                    .app
                    .jmap_email_get(&mut client.session, Vec::new(), get_options(false))
                    .context("cannot read the email state")?
                    .new_state
            }
            WatchDomain::Card => {
                let opts = JmapContactCardGetOptions {
                    ids: Some(Vec::new()),
                    properties: Some(vec![String::from("id")]),
                };

                client
                    .app
                    .jmap_contact_card_get(&mut client.session, opts)
                    .context("cannot read the contact state")?
                    .new_state
            }
            WatchDomain::Event | WatchDomain::Task => {
                let opts = JmapCalendarEventGetOptions {
                    ids: Some(Vec::new()),
                    properties: Some(vec![String::from("id")]),
                    ..Default::default()
                };

                client
                    .app
                    .jmap_calendar_event_get(&mut client.session, opts)
                    .context("cannot read the event state")?
                    .new_state
            }
        })
    }

    /// Lists what the collection holds.
    fn list(&self, client: &mut JmapHost) -> Result<Known> {
        match self.domain {
            WatchDomain::Message => baseline_mailbox(client, &self.id),
            WatchDomain::Card => baseline_addressbook(client, &self.id),
            WatchDomain::Event | WatchDomain::Task => baseline_calendar(client, &self.id),
        }
    }

    /// The JMAP type the event stream subscribes to for this collection.
    fn type_name(&self) -> &'static str {
        match self.domain {
            WatchDomain::Message => "Email",
            WatchDomain::Card => "ContactCard",
            WatchDomain::Event | WatchDomain::Task => "CalendarEvent",
        }
    }

    /// Whether a pushed state change names a state of this collection's
    /// type other than the one the picture was last read at.
    fn moved(&self, change: &JmapStateChange) -> bool {
        change.changed.values().any(|states| {
            states
                .get(self.type_name())
                .is_some_and(|state| *state != self.state)
        })
    }

    /// Reads what moved since `state`, reports it, and advances `state`.
    ///
    /// A server answering part of the changes says so through
    /// `hasMoreChanges`, the rest waiting behind the state it handed back,
    /// so it is read now rather than at the next wake-up. Each answer is
    /// applied whole, so a round failing part way leaves the picture and
    /// the state at the last answer it completed.
    fn round(
        &mut self,
        client: &mut JmapHost,
        resolve: bool,
        on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
    ) -> Result<()> {
        loop {
            let changes = match self.changes(client) {
                Ok(changes) => changes,
                Err(err) if cannot_calculate(&err) => {
                    warn!(
                        "jmap changes cannot be calculated, listing the collection again: {err:#}"
                    );
                    return self.rebase(client, resolve, on_event);
                }
                Err(err) => return Err(err),
            };

            if changes.new_state == self.state {
                return Ok(());
            }

            let more = changes.has_more_changes;
            self.apply(client, changes, resolve, on_event)?;

            if !more {
                return Ok(());
            }
        }
    }

    /// Lists the collection again and reports what differs from the
    /// picture, which it replaces: what the server can no longer tell
    /// through `/changes` (RFC 8620 §5.2).
    ///
    /// The state is read before the listing, as when the watch is armed. A
    /// listing names ids and, for mail, keywords, so an edit to a card or
    /// an event the gap hides is not told.
    fn rebase(
        &mut self,
        client: &mut JmapHost,
        resolve: bool,
        on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
    ) -> Result<()> {
        let state = self.current_state(client)?;
        let listed = self.list(client)?;
        let domain = self.domain;
        let mut reported = Vec::new();
        let mut added = Vec::new();

        for (id, keywords) in &listed {
            let Some(before) = self.known.get(id) else {
                added.push(id.clone());
                continue;
            };

            for flag in keywords.difference(before) {
                let id = id.clone();
                let flag = flag.clone();
                reported.push((WatchEvent::FlagAdded { domain, id, flag }, None));
            }

            for flag in before.difference(keywords) {
                let id = id.clone();
                let flag = flag.clone();
                reported.push((WatchEvent::FlagRemoved { domain, id, flag }, None));
            }
        }

        for id in self.known.keys().filter(|id| !listed.contains_key(*id)) {
            let id = id.clone();
            reported.push((WatchEvent::ItemRemoved { domain, id }, None));
        }

        let mut summaries = BTreeMap::new();

        if resolve && domain == WatchDomain::Message && !added.is_empty() {
            for member in self.fetch(client, added.clone(), true)? {
                summaries.insert(member.id, member.summary);
            }
        }

        for id in added {
            let summary = summaries.remove(&id).flatten();
            reported.push((WatchEvent::ItemAdded { domain, id }, summary));
        }

        self.known = listed;
        self.state = state;

        for (event, summary) in reported {
            on_event(event, summary);
        }

        Ok(())
    }

    /// Reports one `/changes` answer and advances `state` to the one it
    /// hands back.
    fn apply(
        &mut self,
        client: &mut JmapHost,
        changes: JmapChangesOutput,
        resolve: bool,
        on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
    ) -> Result<()> {
        trace!("jmap changes: {changes:?}");

        let touched: Vec<String> = changes
            .created
            .iter()
            .chain(changes.updated.iter())
            .cloned()
            .collect();

        // NOTE: nothing is reported until every request the round makes
        // has answered, so a round failing part way leaves the state and
        // the picture where they were, and can simply be run again.
        let mut reported = Vec::new();

        for id in &changes.destroyed {
            if self.known.contains_key(id) {
                let event = WatchEvent::ItemRemoved {
                    domain: self.domain,
                    id: id.clone(),
                };
                reported.push((event, None));
            }
        }

        let fetched = if touched.is_empty() {
            Vec::new()
        } else {
            self.fetch(client, touched, resolve)?
        };

        for id in &changes.destroyed {
            self.known.remove(id);
        }

        for mut member in fetched {
            // NOTE: the envelope rides the same response the
            // reconciliation reads, so an arrival costs no second request.
            let summary = member.summary.take();

            for event in self.reconcile(member) {
                let summary = matches!(event, WatchEvent::ItemAdded { .. })
                    .then(|| summary.clone())
                    .flatten();
                reported.push((event, summary));
            }
        }

        for (event, summary) in reported {
            on_event(event, summary);
        }

        self.state = changes.new_state;

        Ok(())
    }

    /// Asks this domain's `/changes` what moved since `state`.
    fn changes(&self, client: &mut JmapHost) -> Result<JmapChangesOutput> {
        let state = self.state.clone();

        Ok(match self.domain {
            WatchDomain::Message => client
                .app
                .jmap_email_changes(&mut client.session, state, Default::default())
                .context("cannot read email changes")?,
            WatchDomain::Card => client
                .app
                .jmap_contact_card_changes(&mut client.session, state, Default::default())
                .context("cannot read contact changes")?,
            WatchDomain::Event | WatchDomain::Task => client
                .app
                .jmap_calendar_event_changes(&mut client.session, state, Default::default())
                .context("cannot read event changes")?,
        })
    }

    /// Reads `ids` through this domain's `/get`, in as many calls as the
    /// session's `maxObjectsInGet` asks for (RFC 8620 §5.1), keeping what
    /// membership and, for mail, keywords and the envelope need.
    fn fetch(&self, client: &mut JmapHost, ids: Vec<String>, resolve: bool) -> Result<Vec<Member>> {
        let limit = get_limit(client) as usize;
        let mut members = Vec::with_capacity(ids.len());

        for chunk in ids.chunks(limit) {
            members.extend(self.fetch_chunk(client, chunk.to_vec(), resolve)?);
        }

        Ok(members)
    }

    /// Reads `ids` through one call of this domain's `/get`.
    fn fetch_chunk(
        &self,
        client: &mut JmapHost,
        ids: Vec<String>,
        resolve: bool,
    ) -> Result<Vec<Member>> {
        let inside = |collections: &BTreeMap<String, bool>| {
            collections.get(&self.id).copied().unwrap_or(false)
        };

        Ok(match self.domain {
            WatchDomain::Message => client
                .app
                .jmap_email_get(&mut client.session, ids, get_options(resolve))
                .context("cannot resolve changed emails")?
                .emails
                .into_iter()
                .filter_map(|email| {
                    Some(Member {
                        inside: email.mailbox_ids.as_ref().is_some_and(inside),
                        keywords: render_keywords(email.keywords.as_ref()),
                        summary: resolve.then(|| summarize(&email)),
                        id: email.id?,
                    })
                })
                .collect(),
            WatchDomain::Card => {
                let opts = JmapContactCardGetOptions {
                    ids: Some(ids),
                    properties: Some(vec![String::from("id"), String::from("addressBookIds")]),
                };

                client
                    .app
                    .jmap_contact_card_get(&mut client.session, opts)
                    .context("cannot resolve changed contacts")?
                    .cards
                    .into_iter()
                    .filter_map(|card| {
                        Some(Member {
                            inside: inside(&card.address_book_ids),
                            id: card.id?,
                            ..Default::default()
                        })
                    })
                    .collect()
            }
            WatchDomain::Event | WatchDomain::Task => {
                let opts = JmapCalendarEventGetOptions {
                    ids: Some(ids),
                    properties: Some(vec![String::from("id"), String::from("calendarIds")]),
                    ..Default::default()
                };

                client
                    .app
                    .jmap_calendar_event_get(&mut client.session, opts)
                    .context("cannot resolve changed events")?
                    .events
                    .into_iter()
                    .filter_map(|event| {
                        Some(Member {
                            inside: inside(&event.calendar_ids),
                            id: event.id?,
                            ..Default::default()
                        })
                    })
                    .collect()
            }
        })
    }

    /// Reconciles one resolved item against the picture, and reports what
    /// moved.
    ///
    /// An item leaving the watched collection is a removal, as an IMAP
    /// move out of a mailbox is: the watch reports what the collection
    /// holds, not the account. A known item still inside is an edit for a
    /// card or an event, which `/changes` named because its content moved,
    /// and a keyword delta for a message, which is immutable.
    fn reconcile(&mut self, member: Member) -> Vec<WatchEvent> {
        let Member {
            id,
            inside,
            keywords,
            ..
        } = member;
        let domain = self.domain;

        if !inside {
            return match self.known.remove(&id) {
                Some(_) => vec![WatchEvent::ItemRemoved { domain, id }],
                None => Vec::new(),
            };
        }

        let Some(before) = self.known.insert(id.clone(), keywords.clone()) else {
            return vec![WatchEvent::ItemAdded { domain, id }];
        };

        if domain != WatchDomain::Message {
            return vec![WatchEvent::ItemChanged { domain, id }];
        }

        let mut events = Vec::new();

        // NOTE: one event per keyword, so a hook knows which flag it fired
        // for.
        for flag in keywords.difference(&before) {
            events.push(WatchEvent::FlagAdded {
                domain,
                id: id.clone(),
                flag: flag.clone(),
            });
        }

        for flag in before.difference(&keywords) {
            events.push(WatchEvent::FlagRemoved {
                domain,
                id: id.clone(),
                flag: flag.clone(),
            });
        }

        events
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

/// Holds an EventSource subscription until the server pushes a state the
/// watch does not hold, and says whether one arrived.
///
/// News is the state itself rather than the event: a server may push
/// the states as they stand the moment the stream opens (Fastmail does),
/// and a frame with an empty `changed` map is its keep-alive. The stream
/// is asked to stay open (`closeafter=no`) and dropped on news, since
/// not every server ends it after a state event when asked to. Its host
/// reads in slices that look at the shutdown flag, and a stream that
/// sent nothing, its pings included, for
/// [`PINGS_MISSED`] pings is taken for dead and handed back as ended, to
/// be opened again.
///
/// `last_event_id` is the id of the last event read, sent back so the
/// server pushes what moved between two subscriptions (RFC 8620 §7.3).
///
/// The subscription opens a session of its own, its credential resolved
/// again, and leaves the client's connection to the next round.
fn subscribe(
    view: &AppView,
    config: &JmapConfig,
    watched: &[Watched],
    ping: u64,
    last_event_id: &mut Option<String>,
) -> Result<bool> {
    let resolver = &mut SecretResolver::new();
    let mut source = connect(view, config, resolver)?;
    let types: Vec<&str> = watched.iter().map(Watched::type_name).collect();
    let opts = JmapEventSourceOptions {
        last_event_id: last_event_id.clone(),
        ..Default::default()
    };

    let silence = match ping {
        0 => None,
        ping => Some(Duration::from_secs(ping * PINGS_MISSED)),
    };
    source.app.modules.net.set_silence(silence);
    source.forget_silence();

    let close_after = JmapCloseAfter::No;
    let session = &mut source.session;
    let opened = source
        .app
        .jmap_event_source_open(session, &types, ping, close_after, opts);
    let mut stream = match opened {
        Ok(stream) => stream,
        Err(_) if source.app.modules.net.silent().is_some() => {
            debug!("jmap event stream missed {PINGS_MISSED} pings before its head, reopening it");
            return Ok(false);
        }
        Err(err) if lost_before_head(&err) => {
            debug!("jmap event stream lost before its head, reopening it: {err}");
            return Ok(false);
        }
        Err(err) => return Err(source.silenced(err.into())),
    };

    loop {
        match source
            .app
            .jmap_event_source_next(&mut source.session, &mut stream)
        {
            Ok(Some(JmapEventSourceEvent::Change(frame))) => {
                trace!("jmap state change: {:?}", frame.change);

                if let Some(id) = frame.id.filter(|id| !id.is_empty()) {
                    *last_event_id = Some(id);
                }

                if watched.iter().any(|watched| watched.moved(&frame.change)) {
                    return Ok(true);
                }
            }
            Ok(Some(JmapEventSourceEvent::Ping)) => continue,
            Ok(None) => return Ok(false),
            Err(_) if view.shutdown.load(Ordering::SeqCst) => return Ok(false),
            Err(_) if source.app.modules.net.silent().is_some() => {
                debug!("jmap event stream missed {PINGS_MISSED} pings, reopening it");
                return Ok(false);
            }
            Err(err) => return Err(source.silenced(err.into())),
        }
    }
}

/// Whether an event stream failed on its connection once it was open:
/// ended, failed or interrupted by a shutdown while its head was read,
/// which the subscription opens again from its last event id, as a
/// stream ending later is, or stops at once on a shutdown. A connection
/// that could not open, and any answer of the server, are failures.
fn lost_before_head(err: &JmapClientError) -> bool {
    matches!(
        err.http_send_error(),
        Some(HttpSendError::Send(_) | HttpSendError::Net(_))
    )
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

/// Whether the failure is a server that can no longer tell what moved
/// since the state it was asked from, which asks for a listing rather
/// than a retry.
fn cannot_calculate(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<JmapMethodError>(),
            Some(JmapMethodError::CannotCalculateChanges { .. })
        )
    })
}

/// Lists what the watched mailbox holds, with each message's keywords.
fn baseline_mailbox(client: &mut JmapHost, mailbox_id: &str) -> Result<Known> {
    baseline(client, |client, position, limit| {
        let filter = JmapEmailFilter {
            in_mailbox: Some(mailbox_id.to_string()),
            ..Default::default()
        };
        let opts = JmapEmailQueryOptions {
            filter: Some(filter.into()),
            position: Some(position),
            limit: Some(limit),
            properties: Some(vec![JmapEmailProperty::Id, JmapEmailProperty::Keywords]),
            ..Default::default()
        };

        let listed = client
            .app
            .jmap_email_query(&mut client.session, opts)
            .context("cannot list the watched mailbox")?;

        Ok(Page {
            held: (listed.emails.len() + listed.not_found.len()) as u64,
            total: listed.total,
            members: listed
                .emails
                .into_iter()
                .filter_map(|email| Some((email.id?, render_keywords(email.keywords.as_ref()))))
                .collect(),
        })
    })
}

/// Lists what the watched addressbook holds.
fn baseline_addressbook(client: &mut JmapHost, addressbook_id: &str) -> Result<Known> {
    baseline(client, |client, position, limit| {
        let filter = JmapContactCardFilter {
            in_address_book: Some(addressbook_id.to_string()),
            ..Default::default()
        };
        let opts = JmapContactCardQueryOptions {
            filter: Some(filter),
            position: Some(position),
            limit: Some(limit),
            properties: Some(vec![String::from("id")]),
            ..Default::default()
        };

        let listed = client
            .app
            .jmap_contact_card_query(&mut client.session, opts)
            .context("cannot list the watched addressbook")?;

        Ok(Page {
            held: (listed.cards.len() + listed.not_found.len()) as u64,
            total: listed.total,
            members: listed
                .cards
                .into_iter()
                .filter_map(|card| Some((card.id?, BTreeSet::new())))
                .collect(),
        })
    })
}

/// Lists what the watched calendar holds, one id per series.
fn baseline_calendar(client: &mut JmapHost, calendar_id: &str) -> Result<Known> {
    baseline(client, |client, position, limit| {
        let filter = JmapCalendarEventFilter {
            in_calendar: Some(calendar_id.to_string()),
            ..Default::default()
        };
        let opts = JmapCalendarEventQueryOptions {
            filter: Some(filter),
            position: Some(position),
            limit: Some(limit),
            properties: Some(vec![String::from("id")]),
            ..Default::default()
        };

        let listed = client
            .app
            .jmap_calendar_event_query(&mut client.session, opts)
            .context("cannot list the watched calendar")?;

        Ok(Page {
            held: (listed.events.len() + listed.not_found.len()) as u64,
            total: listed.total,
            members: listed
                .events
                .into_iter()
                .filter_map(|event| Some((event.id?, BTreeSet::new())))
                .collect(),
        })
    })
}

/// Lists a collection page by page through `list`, given a position and a
/// limit, until a page comes back empty or `total` items were read.
///
/// An item leaving between two pages shifts the next ones up and hides
/// one, so a listing whose count does not end as the server's `total` is
/// read again from the start, [`LISTINGS`] times at most.
fn baseline(
    client: &mut JmapHost,
    mut list: impl FnMut(&mut JmapHost, u64, u64) -> Result<Page>,
) -> Result<Known> {
    let limit = get_limit(client);

    for listing in 1..=LISTINGS {
        let mut known = Known::new();
        let mut position = 0;

        let total = loop {
            let page = list(client, position, limit)?;

            if page.held == 0 {
                break page.total;
            }

            position += page.held;
            known.extend(page.members);

            if page.total.is_some_and(|total| position >= total) {
                break page.total;
            }
        };

        match total {
            Some(total) if known.len() as u64 != total => {
                debug!(
                    "jmap listing {listing} read {} of {total} items",
                    known.len()
                );
            }
            _ => return Ok(known),
        }
    }

    bail!("The watched collection kept moving while it was listed {LISTINGS} times")
}

/// How many ids one `/get` or one listing page asks for: the session's
/// `maxObjectsInGet` (RFC 8620 §2), [`PAGE`] at most.
fn get_limit(client: &JmapHost) -> u64 {
    client
        .session
        .session
        .as_ref()
        .and_then(|session| session.core_capability().max_objects_in_get)
        .unwrap_or(PAGE)
        .clamp(1, PAGE)
}

/// Resolves a mailbox name into the id every other call speaks.
///
/// The name matches case-insensitively, then falls back to the
/// special-use role, so `INBOX` finds the inbox on a server naming it in
/// another language.
fn resolve_mailbox(client: &mut JmapHost, mailbox: &str) -> Result<String> {
    let listed = client
        .app
        .jmap_mailbox_get(&mut client.session, Default::default())
        .context("cannot list mailboxes")?;

    let by_name = listed.mailboxes.iter().find(|candidate| {
        candidate
            .name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(mailbox))
    });

    let found = by_name.or_else(|| {
        mailbox.eq_ignore_ascii_case("INBOX").then(|| {
            listed
                .mailboxes
                .iter()
                .find(|candidate| candidate.role == Some(JmapMailboxRole::Inbox))
        })?
    });

    found.and_then(|mailbox| mailbox.id.clone()).ok_or_else(|| {
        let message = format!("Mailbox `{mailbox}` not found on the JMAP server");
        error::not_found(WatchDomain::Message, message)
    })
}

/// Resolves an addressbook, by name case-insensitively or by id.
fn resolve_addressbook(client: &mut JmapHost, addressbook: &str) -> Result<String> {
    let listed = client
        .app
        .jmap_address_book_get(&mut client.session, Default::default())
        .context("cannot list addressbooks")?;

    listed
        .address_books
        .into_iter()
        .map(|candidate| (candidate.id, candidate.name))
        .find_map(|(id, name)| matches_collection(id, name, addressbook))
        .ok_or_else(|| {
            let message = format!("Addressbook `{addressbook}` not found on the JMAP server");
            error::not_found(WatchDomain::Card, message)
        })
}

/// Resolves a calendar, by name case-insensitively or by id.
fn resolve_calendar(client: &mut JmapHost, calendar: &str) -> Result<String> {
    let listed = client
        .app
        .jmap_calendar_get(&mut client.session, Default::default())
        .context("cannot list calendars")?;

    listed
        .calendars
        .into_iter()
        .map(|candidate| (candidate.id, candidate.name))
        .find_map(|(id, name)| matches_collection(id, name, calendar))
        .ok_or_else(|| {
            let message = format!("Calendar `{calendar}` not found on the JMAP server");
            error::not_found(WatchDomain::Event, message)
        })
}

/// The id of a listed collection, when `wanted` names it by id or by
/// name.
fn matches_collection(id: Option<String>, name: Option<String>, wanted: &str) -> Option<String> {
    let id = id?;
    let named = name.is_some_and(|name| name.eq_ignore_ascii_case(wanted));

    (id == wanted || named).then_some(id)
}

/// The `Email/get` properties each call needs: ids only for a state
/// probe, plus what a change is judged against otherwise.
fn get_options(envelope: bool) -> JmapEmailGetOptions {
    let mut properties = vec![
        JmapEmailProperty::Id,
        JmapEmailProperty::MailboxIds,
        JmapEmailProperty::Keywords,
    ];

    // NOTE: the envelope is asked for only when a hook consumes one, the
    // rule IMAP resolves an arrival under, except that here it costs
    // properties on a request already being made rather than a second
    // connection.
    if envelope {
        properties.push(JmapEmailProperty::Subject);
        properties.push(JmapEmailProperty::ReceivedAt);
        properties.push(JmapEmailProperty::From);
        properties.push(JmapEmailProperty::To);
    }

    JmapEmailGetOptions {
        properties: Some(properties),
        ..Default::default()
    }
}

/// Renders JMAP keywords under the names a hook filter matches, so a
/// filter written for IMAP fires here too.
fn render_keywords(keywords: Option<&BTreeMap<String, bool>>) -> BTreeSet<String> {
    let Some(keywords) = keywords else {
        return BTreeSet::new();
    };

    keywords
        .iter()
        .filter(|(_, set)| **set)
        .map(|(keyword, _)| match keyword.as_str() {
            "$seen" => String::from("Seen"),
            "$flagged" => String::from("Flagged"),
            "$answered" => String::from("Answered"),
            "$draft" => String::from("Draft"),
            "$forwarded" => String::from("Passed"),
            keyword => keyword.to_string(),
        })
        .collect()
}

/// What the watch knows of a collection: an item id to its keywords,
/// empty for anything but mail.
type Known = BTreeMap<String, BTreeSet<String>>;

/// One page of a baseline listing.
struct Page {
    /// The ids the page named, the ones gone by the time they were read
    /// included, which is how far the next page starts.
    held: u64,
    /// How many items the collection holds, when the server counted them.
    total: Option<u64>,
    /// The items read, each with its keywords.
    members: Vec<(String, BTreeSet<String>)>,
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        path::Path,
        sync::{Mutex, mpsc},
        thread,
    };

    use io_jmap::rfc8621::email::JmapEmailAddress;
    use tempfile::TempDir;

    use crate::jmap::*;

    fn watched(domain: WatchDomain) -> Watched {
        Watched {
            domain,
            id: String::from("C1"),
            known: Known::new(),
            state: String::new(),
        }
    }

    fn member(id: &str, inside: bool) -> Member {
        Member {
            id: String::from(id),
            inside,
            ..Default::default()
        }
    }

    /// The envelope a hook templates against comes out of the response the
    /// reconciliation reads, so an arrival costs no second request.
    #[test]
    fn an_envelope_is_read_from_the_round_s_own_response() {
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
        // NOTE: a recipient with no personal name still has an address,
        // which is what the combined `$recipient` falls back to.
        assert_eq!(None, summary.to_name);
        assert_eq!(Some(String::from("alice@example.org")), summary.to_addr);
    }

    /// An arrival on an account with no arrival hook is not resolved,
    /// so the envelope properties are not even asked for.
    #[test]
    fn the_envelope_is_asked_for_only_when_a_hook_wants_it() {
        // NOTE: JmapEmailProperty carries no PartialEq, so the list is
        // read as it renders.
        let bare = format!("{:?}", get_options(false).properties);
        assert!(!bare.contains("Subject"), "got {bare}");
        assert!(bare.contains("MailboxIds"), "got {bare}");

        let resolved = format!("{:?}", get_options(true).properties);
        assert!(resolved.contains("Subject"), "got {resolved}");
        assert!(resolved.contains("From"), "got {resolved}");
        assert!(resolved.contains("To"), "got {resolved}");
        assert!(resolved.contains("ReceivedAt"), "got {resolved}");
    }

    /// A card is mutable, so a known one named again is an edit, where a
    /// message named again only moved its keywords.
    #[test]
    fn a_known_card_named_again_is_an_edit() {
        let mut cards = watched(WatchDomain::Card);
        let changed = WatchEvent::ItemChanged {
            domain: WatchDomain::Card,
            id: String::from("A"),
        };

        assert_eq!(
            vec![WatchEvent::ItemAdded {
                domain: WatchDomain::Card,
                id: String::from("A"),
            }],
            cards.reconcile(member("A", true)),
        );
        assert_eq!(vec![changed], cards.reconcile(member("A", true)));

        let mut mail = watched(WatchDomain::Message);
        mail.reconcile(member("M", true));
        assert!(mail.reconcile(member("M", true)).is_empty());
    }

    /// An event moved to another calendar leaves the watched one, and one
    /// moved in arrives, whatever the account still holds.
    #[test]
    fn an_event_crossing_the_calendar_is_an_arrival_or_a_removal() {
        let mut events = watched(WatchDomain::Event);

        assert!(events.reconcile(member("E", false)).is_empty());
        assert_eq!(
            vec![WatchEvent::ItemAdded {
                domain: WatchDomain::Event,
                id: String::from("E"),
            }],
            events.reconcile(member("E", true)),
        );
        assert_eq!(
            vec![WatchEvent::ItemRemoved {
                domain: WatchDomain::Event,
                id: String::from("E"),
            }],
            events.reconcile(member("E", false)),
        );
    }

    /// Fastmail pushes the states as they stand when a stream opens, so a
    /// state the watch already holds is not news, nor is another type's.
    #[test]
    fn only_a_state_the_watch_does_not_hold_is_news() {
        let mut cards = watched(WatchDomain::Card);
        cards.state = String::from("S1");

        let change = |kind: &str, state: &str| JmapStateChange {
            r#type: String::from("StateChange"),
            changed: [(
                String::from("u1"),
                [(String::from(kind), String::from(state))].into(),
            )]
            .into(),
        };

        assert!(!cards.moved(&change("ContactCard", "S1")));
        assert!(!cards.moved(&change("Email", "S2")));
        assert!(cards.moved(&change("ContactCard", "S2")));
    }

    #[test]
    fn a_collection_matches_by_name_or_by_id() {
        let listed = || (Some(String::from("b1")), Some(String::from("Personal")));

        let (id, name) = listed();
        assert_eq!(
            Some(String::from("b1")),
            matches_collection(id, name, "personal")
        );

        let (id, name) = listed();
        assert_eq!(Some(String::from("b1")), matches_collection(id, name, "b1"));

        let (id, name) = listed();
        assert_eq!(None, matches_collection(id, name, "Work"));
    }

    /// The failure opening a session meets on a server answering its first
    /// request with `status`.
    fn refused(status: &'static str) -> anyhow::Error {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim_end().is_empty() {
                    break;
                }
            }

            let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
            let _ = stream.write_all(answer.as_bytes());
        });

        let config: JmapConfig = toml::from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"http://{addr}/jmap/session\"\nauth.header.raw = \"token\"\n"
        ))
        .unwrap();

        probe(&config, &mut SecretResolver::new()).err().unwrap()
    }

    #[test]
    fn a_session_refused_with_403_or_429_carries_its_code() {
        let denied = refused("403 Forbidden");
        let limited = refused("429 Too Many Requests");

        assert_eq!(
            Some(ErrorCode::PermissionDenied),
            crate::error::code(&denied),
            "{denied:#}"
        );
        assert_eq!(
            Some(ErrorCode::RateLimited),
            crate::error::code(&limited),
            "{limited:#}"
        );
    }

    /// What the loopback JMAP server of [`serve`] holds.
    #[derive(Default)]
    struct Mock {
        /// The one bearer token taken, any other answered 401.
        token: String,
        /// How many messages the inbox holds, `e1` to `e<held>`, the
        /// Email state being `s<held>`.
        held: u64,
        /// The most ids one `Email/query` answers, none when 0.
        cap: u64,
        /// Whether a message arrives right after the listing reaches the
        /// end of the inbox.
        arrive: bool,
        /// Whether the event stream sends its head and then nothing, as a
        /// stream gone dead reads.
        silent: bool,
        /// How often the event stream pings, sending nothing else, when
        /// set.
        pings: Option<Duration>,
        /// Whether a method call is never answered.
        silent_api: bool,
        /// Whether the event stream closes before its head.
        dropped: bool,
        /// How many event streams were opened.
        subscriptions: u64,
        /// The oldest Email state `Email/changes` reads from, an older one
        /// answered `cannotCalculateChanges`, as a server whose history no
        /// longer reaches that far.
        floor: u64,
        /// The most ids one `Email/changes` names, every change when 0.
        max_changes: u64,
        /// The `maxObjectsInGet` the session declares, 500 when 0; an
        /// `Email/get` naming more is answered `requestTooLarge`.
        max_get: u64,
    }

    /// A loopback JMAP server answering from `mock`: the session, the inbox,
    /// its messages, their changes, and an event stream pushing the Email
    /// state `s<held + 1>`.
    fn serve(mock: Arc<Mutex<Mock>>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    return;
                };
                let mock = mock.clone();
                thread::spawn(move || answer(stream, &mock, addr));
            }
        });

        addr
    }

    /// Answers the requests of one connection of [`serve`].
    fn answer(mut stream: TcpStream, mock: &Mutex<Mock>, addr: SocketAddr) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());

        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }

            let path = line.split(' ').nth(1).unwrap_or_default().to_string();
            let mut auth = String::new();
            let mut len = 0;

            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end();
                if header.is_empty() {
                    break;
                }

                let (name, value) = header.split_once(':').unwrap();
                match name.to_ascii_lowercase().as_str() {
                    "authorization" => auth = value.trim().to_string(),
                    "content-length" => len = value.trim().parse().unwrap(),
                    _ => (),
                }
            }

            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let mut mock = mock.lock().unwrap();

            if auth != format!("Bearer {}", mock.token) {
                let refusal = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n";
                stream.write_all(refusal.as_bytes()).unwrap();
                continue;
            }

            if path.starts_with("/es") {
                mock.subscriptions += 1;

                if mock.dropped {
                    return;
                }

                let state = mock.held + 1;
                let silent = mock.silent;
                let pings = mock.pings;
                drop(mock);
                let frame = format!(
                    "event: state\ndata: {{\"@type\":\"StateChange\",\
                     \"changed\":{{\"A1\":{{\"Email\":\"s{state}\"}}}}}}\n\n"
                );
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                            Transfer-Encoding: chunked\r\n\r\n";
                let chunk = format!("{head}{:x}\r\n{frame}\r\n", frame.len());
                let chunk = if silent || pings.is_some() {
                    String::from(head)
                } else {
                    chunk
                };
                stream.write_all(chunk.as_bytes()).unwrap();

                if let Some(every) = pings {
                    let ping = "event: ping\ndata: {}\n\n";
                    let ping = format!("{:x}\r\n{ping}\r\n", ping.len());

                    loop {
                        thread::sleep(every);
                        if stream.write_all(ping.as_bytes()).is_err() {
                            return;
                        }
                    }
                }

                let _ = reader.read_line(&mut String::new());
                return;
            }

            if mock.silent_api && !body.is_empty() {
                drop(mock);
                thread::sleep(Duration::from_secs(30));
                return;
            }

            let json = if body.is_empty() {
                session(addr, mock.max_get)
            } else {
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let mut ids = serde_json::Value::Null;
                let mut responses = Vec::new();

                for call in request["methodCalls"].as_array().unwrap() {
                    let name = call[0].as_str().unwrap();
                    let args = mock.call(name, &call[1], &mut ids);
                    let name = if args.get("type").is_some() {
                        "error"
                    } else {
                        name
                    };
                    responses.push(serde_json::json!([name, args, call[2]]));
                }

                serde_json::json!({ "methodResponses": responses, "sessionState": "sess1" })
            };

            let json = json.to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                json.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(json.as_bytes()).unwrap();
        }
    }

    impl Mock {
        /// Answers one method call, `ids` holding what the last
        /// `Email/query` listed for a back-reference to read.
        fn call(
            &mut self,
            name: &str,
            args: &serde_json::Value,
            ids: &mut serde_json::Value,
        ) -> serde_json::Value {
            let state = format!("s{}", self.held);

            match name {
                "Mailbox/get" => serde_json::json!({
                    "accountId": "A1", "state": "m1", "notFound": [],
                    "list": [{ "id": "mb1", "name": "Inbox", "role": "inbox" }],
                }),
                "Email/query" => {
                    let position = args["position"].as_u64().unwrap_or(0);
                    let mut limit = args["limit"].as_u64().unwrap_or(self.held);
                    if self.cap > 0 {
                        limit = limit.min(self.cap);
                    }

                    let total = self.held;
                    let end = (position + limit).min(total);
                    *ids = (position + 1..=end).map(|i| format!("e{i}")).collect();

                    if self.arrive && end >= total {
                        self.arrive = false;
                        self.held += 1;
                    }

                    serde_json::json!({
                        "accountId": "A1", "queryState": "q", "canCalculateChanges": false,
                        "position": position, "total": total, "ids": ids,
                    })
                }
                "Email/get" => {
                    let wanted = if args.get("#ids").is_some() {
                        ids.clone()
                    } else {
                        args["ids"].clone()
                    };
                    let wanted = wanted.as_array().unwrap();

                    if self.max_get > 0 && wanted.len() as u64 > self.max_get {
                        return serde_json::json!({ "type": "requestTooLarge" });
                    }

                    let list: Vec<_> = wanted
                        .iter()
                        .map(|id| {
                            serde_json::json!({
                                "id": id, "mailboxIds": { "mb1": true }, "keywords": {},
                            })
                        })
                        .collect();

                    serde_json::json!({
                        "accountId": "A1", "state": state, "list": list, "notFound": [],
                    })
                }
                "Email/changes" => {
                    let since = args["sinceState"].as_str().unwrap();
                    let since: u64 = since[1..].parse().unwrap();

                    if since < self.floor {
                        return serde_json::json!({
                            "type": "cannotCalculateChanges",
                            "description": "outdated sinceState",
                        });
                    }

                    let end = match self.max_changes {
                        0 => self.held,
                        max => (since + max).min(self.held),
                    };
                    let created: Vec<_> = (since + 1..=end).map(|i| format!("e{i}")).collect();

                    serde_json::json!({
                        "accountId": "A1", "oldState": format!("s{since}"),
                        "newState": format!("s{end}"), "hasMoreChanges": end < self.held,
                        "created": created, "updated": [], "destroyed": [],
                    })
                }
                _ => serde_json::json!({ "type": "unknownMethod" }),
            }
        }
    }

    /// The session [`serve`] answers, declaring `max_get` objects per
    /// `/get`, 500 when 0.
    fn session(addr: SocketAddr, max_get: u64) -> serde_json::Value {
        let max_get = if max_get == 0 { 500 } else { max_get };

        serde_json::json!({
            "username": "u",
            "state": "sess1",
            "apiUrl": format!("http://{addr}/api"),
            "downloadUrl": format!("http://{addr}/dl/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
            "uploadUrl": format!("http://{addr}/ul/{{accountId}}"),
            "eventSourceUrl": format!("http://{addr}/es?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
            "capabilities": {
                "urn:ietf:params:jmap:core": {
                    "maxSizeUpload": 1, "maxConcurrentUpload": 1,
                    "maxSizeRequest": 1, "maxConcurrentRequests": 1,
                    "maxCallsInRequest": 16, "maxObjectsInGet": max_get,
                    "maxObjectsInSet": 500, "collationAlgorithms": [],
                },
                "urn:ietf:params:jmap:mail": {},
            },
            "accounts": {
                "A1": {
                    "name": "u", "isPersonal": true, "isReadOnly": false,
                    "accountCapabilities": { "urn:ietf:params:jmap:mail": {} },
                },
            },
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A1" },
        })
    }

    /// The view of a session of `config`, its reads looking at `shutdown`,
    /// leaked so that a host built from it outlives the helper building it.
    fn leaked(config: &JmapConfig, shutdown: &Arc<AtomicBool>) -> &'static AppView {
        let view = view(config, &mut SecretResolver::new(), shutdown).unwrap();
        Box::leak(Box::new(view))
    }

    /// An account on [`serve`] whose token command reads `token`.
    fn on_mock(addr: SocketAddr, token: &Path) -> JmapConfig {
        toml::from_str(&format!(
            "mailbox = \"INBOX\"\nserver = \"http://{addr}/session\"\n\
             auth.bearer.token.command = [\"cat\", \"{}\"]\n",
            token.display()
        ))
        .unwrap()
    }

    /// A session opened on [`serve`] answering from `mock`, its token `T1`.
    fn opened(mock: Mock) -> (JmapHost<'static>, JmapConfig, Arc<Mutex<Mock>>, TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("token");
        fs::write(&token, "T1").unwrap();
        let mock = Arc::new(Mutex::new(Mock {
            token: String::from("T1"),
            ..mock
        }));

        let config = on_mock(serve(mock.clone()), &token);
        let view = leaked(&config, &Arc::default());
        let client = connect(view, &config, &mut SecretResolver::new()).unwrap();

        (client, config, mock, dir)
    }

    /// A session opened on `T1`, the server then taking `T2` alone, as a
    /// token rotating while the watch holds it.
    fn expired() -> (JmapHost<'static>, JmapConfig, TempDir) {
        let held = Mock {
            held: 1,
            ..Default::default()
        };
        let (client, config, mock, dir) = opened(held);

        fs::write(dir.path().join("token"), "T2").unwrap();
        mock.lock().unwrap().token = String::from("T2");

        (client, config, dir)
    }

    #[test]
    fn a_round_retried_presents_the_credential_resolved_again() {
        let (mut client, config, _dir) = expired();
        let mut watched = [watched(WatchDomain::Message)];
        watched[0].state = String::from("s1");
        let shutdown = Arc::new(AtomicBool::new(false));

        let round = rounds(
            &mut client,
            leaked(&config, &shutdown),
            &config,
            &mut watched,
            false,
            &mut |_, _| (),
        );

        round.unwrap();
    }

    #[test]
    fn a_subscription_presents_the_credential_resolved_again() {
        let (_client, config, _dir) = expired();
        let mut watched = watched(WatchDomain::Message);
        watched.state = String::from("s1");
        let shutdown = Arc::new(AtomicBool::new(false));

        let news = subscribe(
            leaked(&config, &shutdown),
            &config,
            &[watched],
            0,
            &mut None,
        );

        assert!(news.unwrap());
    }

    #[test]
    fn a_baseline_reads_every_page_the_server_answers() {
        let capped = Mock {
            held: 5,
            cap: 2,
            ..Default::default()
        };
        let (mut client, _config, _mock, _dir) = opened(capped);

        let watched = Watched::arm(&mut client, WatchDomain::Message, "INBOX").unwrap();

        assert_eq!(5, watched.known.len());
    }

    #[test]
    fn an_arrival_while_the_baseline_is_listed_is_reported() {
        let arriving = Mock {
            held: 3,
            arrive: true,
            ..Default::default()
        };
        let (mut client, _config, _mock, _dir) = opened(arriving);
        let mut watched = Watched::arm(&mut client, WatchDomain::Message, "INBOX").unwrap();
        let mut events = Vec::new();

        watched
            .round(&mut client, false, &mut |event, _| events.push(event))
            .unwrap();

        let added = WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: String::from("e4"),
        };
        assert_eq!(vec![added], events);
    }

    #[test]
    fn a_listing_short_of_its_total_is_read_again() {
        let (mut client, _config, _mock, _dir) = opened(Mock::default());
        let mut listings = 0;

        let known = baseline(&mut client, |_, position, _| {
            if position == 0 {
                listings += 1;
            }

            let ids: &[&str] = match (listings, position) {
                (1, 0) => &["e1"],
                (1, _) => &[],
                (_, 0) => &["e1", "e2"],
                _ => &[],
            };

            Ok(Page {
                held: ids.len() as u64,
                total: Some(2),
                members: ids
                    .iter()
                    .map(|id| (id.to_string(), BTreeSet::new()))
                    .collect(),
            })
        })
        .unwrap();

        assert_eq!(2, listings);
        assert_eq!(2, known.len());
    }

    #[test]
    fn an_event_stream_missing_its_pings_is_opened_again() {
        let silent = Mock {
            held: 1,
            silent: true,
            ..Default::default()
        };
        let (_client, config, _mock, _dir) = opened(silent);
        let (sent, got) = mpsc::channel();

        thread::spawn(move || {
            let mut watched = watched(WatchDomain::Message);
            watched.state = String::from("s1");
            let shutdown = Arc::new(AtomicBool::new(false));
            let news = subscribe(
                leaked(&config, &shutdown),
                &config,
                &[watched],
                1,
                &mut None,
            );
            sent.send(news.map_err(|err| err.to_string())).unwrap();
        });

        let news = got.recv_timeout(Duration::from_secs(15)).unwrap();
        assert_eq!(Ok(false), news);
    }

    /// A method call the server never answers fails once the request's
    /// silence passed, saying so.
    #[test]
    fn a_request_the_server_never_answers_fails() {
        let silent = Mock {
            held: 1,
            silent_api: true,
            ..Default::default()
        };
        let (sent, got) = mpsc::channel();

        thread::spawn(move || {
            let (mut client, _config, _mock, _dir) = opened(silent);
            let armed = Watched::arm(&mut client, WatchDomain::Message, "INBOX");
            let armed = armed.map_err(|err| format!("{:#}", client.silenced(err)));
            sent.send(armed.map(drop)).unwrap();
        });

        let armed = got.recv_timeout(REQUEST_SILENCE * 2).unwrap();
        let err = armed.unwrap_err();
        assert!(err.contains("sent nothing"), "{err}");
    }
    /// A stream closed before its head is opened again, as one ending
    /// later is, rather than failing the session.
    #[test]
    fn a_stream_lost_before_its_head_is_opened_again() {
        let dropping = Mock {
            held: 1,
            dropped: true,
            ..Default::default()
        };
        let (_client, config, _mock, _dir) = opened(dropping);
        let mut watched = watched(WatchDomain::Message);
        watched.state = String::from("s1");
        let shutdown = Arc::new(AtomicBool::new(false));

        let news = subscribe(
            leaked(&config, &shutdown),
            &config,
            &[watched],
            1,
            &mut None,
        );
        assert!(!news.unwrap());
    }

    /// A stream pinging slower than a request may stay silent, but within
    /// its three pings, stays open: its deadline is its pings'.
    #[test]
    fn a_stream_pinging_slower_than_a_request_stays_open() {
        let pinging = Mock {
            held: 1,
            pings: Some(REQUEST_SILENCE + Duration::from_secs(2)),
            ..Default::default()
        };
        let (_client, config, mock, _dir) = opened(pinging);
        let shutdown = Arc::new(AtomicBool::new(false));
        let stopper = shutdown.clone();
        let (sent, got) = mpsc::channel();

        thread::spawn(move || {
            let mut watched = watched(WatchDomain::Message);
            watched.state = String::from("s1");
            let news = subscribe(
                leaked(&config, &shutdown),
                &config,
                &[watched],
                3,
                &mut None,
            );
            sent.send(news.map_err(|err| err.to_string())).unwrap();
        });

        thread::sleep(REQUEST_SILENCE * 3);
        assert!(got.try_recv().is_err(), "the stream ended before the stop");
        poll::stop(&stopper);

        let news = got.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(Ok(false), news);
        assert_eq!(1, mock.lock().unwrap().subscriptions);
    }

    #[test]
    fn changes_it_cannot_calculate_are_read_from_a_listing() {
        let held = Mock {
            held: 2,
            ..Default::default()
        };
        let (mut client, config, mock, _dir) = opened(held);
        let mut watched = [Watched::arm(&mut client, WatchDomain::Message, "INBOX").unwrap()];
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut events = Vec::new();

        {
            let mut mock = mock.lock().unwrap();
            mock.held = 3;
            mock.floor = 3;
        }

        for _ in 0..2 {
            rounds(
                &mut client,
                leaked(&config, &shutdown),
                &config,
                &mut watched,
                false,
                &mut |event, _| events.push(event),
            )
            .unwrap();
        }

        let added = WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: String::from("e3"),
        };
        assert_eq!(vec![added], events);
    }

    #[test]
    fn a_round_reads_every_page_of_changes() {
        let paged = Mock {
            held: 1,
            max_changes: 2,
            ..Default::default()
        };
        let (mut client, _config, mock, _dir) = opened(paged);
        let mut watched = Watched::arm(&mut client, WatchDomain::Message, "INBOX").unwrap();
        let mut events = Vec::new();

        mock.lock().unwrap().held = 4;

        watched
            .round(&mut client, false, &mut |event, _| events.push(event))
            .unwrap();

        let added = |id: &str| WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: String::from(id),
        };
        assert_eq!(vec![added("e2"), added("e3"), added("e4")], events);
        assert_eq!("s4", watched.state);
    }

    #[test]
    fn a_round_reads_more_changes_than_one_get_takes() {
        let capped = Mock {
            held: 1,
            max_get: 2,
            ..Default::default()
        };
        let (mut client, _config, mock, _dir) = opened(capped);
        let mut watched = Watched::arm(&mut client, WatchDomain::Message, "INBOX").unwrap();
        let mut events = Vec::new();

        mock.lock().unwrap().held = 6;

        watched
            .round(&mut client, true, &mut |event, _| events.push(event))
            .unwrap();

        let added = |id: &str| WatchEvent::ItemAdded {
            domain: WatchDomain::Message,
            id: String::from(id),
        };
        let expected = ["e2", "e3", "e4", "e5", "e6"].map(added).to_vec();
        assert_eq!(expected, events);
        assert_eq!("s6", watched.state);
    }
}
