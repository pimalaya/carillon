//! # Gmail
//!
//! The Gmail backend: one label watched through `users.history.list`.
//!
//! The watch keeps the history cursor and asks what moved since, scoped
//! to the label. A message added with the label, or the label added to a
//! message, is an arrival; deleted, or the label taken off, a removal.
//! `UNREAD` and `STARRED` are the shared `Seen` (inverted) and `Flagged`.
//!
//! io-gmail ships a poll coroutine of its own, which reads every arrival
//! and groups what a tick saw by kind. The rounds here run the same
//! requests on the client: an envelope is read only when a hook wants
//! it, the events keep the order of the history, and a lost connection
//! is reopened and the round run again from the same cursor. The cursor
//! outlives a lost session, the next one reading what moved meanwhile.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow};
use io_gmail::pim::GmailPimConfig;
use io_gmail::v1::{
    client::{GmailRun, GmailSession},
    history_poll::GMAIL_HISTORY_POLL_MAX_PAGES,
    rest::{
        history::{GmailHistory, list::GmailHistoryListParams},
        labels::GmailLabel,
        messages::{GmailMessage, GmailMessageFormat},
    },
    send::GmailSendError,
};
use io_http::layer::HttpLayer;
use io_pim::endpoint::PimEndpoint;
use log::{debug, trace, warn};
use mime::{codec::rfc2047, tree::field::address::parse_addresses};
use pimalaya_config::secret::SecretResolver;

use crate::{
    app::{App, AppView, net::SILENCE},
    config::gmail::GmailConfig,
    endpoint::{EndpointHost, resolved},
    error::{self, ErrorCode, GoogleAnswer, google_code},
    event::{ItemSummary, WatchDomain, WatchEvent},
    poll,
};

/// How long the watch waits between two polls.
const POLL_INTERVAL: Duration = Duration::from_secs(60);
/// The headers an arrival's envelope is read from.
const ENVELOPE_HEADERS: &[&str] = &["Subject", "From", "To", "Date"];
/// The system label whose absence is the shared `Seen`.
const UNREAD: &str = "UNREAD";
/// The system label that is the shared `Flagged`.
const STARRED: &str = "STARRED";

/// Carillon's host serving the Gmail API.
pub type GmailHost = EndpointHost<GmailPimConfig>;

/// The view a Gmail session opens a connection with, its proxy
/// password resolved through `resolver`, its reads looking at `shutdown`
/// and waiting [`SILENCE`] at most.
fn view(
    config: &GmailConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<AppView> {
    let proxy = config.proxy.as_ref();
    AppView::new(&config.tls, proxy, resolver, shutdown, Some(SILENCE))
}

/// The binding of a `gmail` block, the owner and ALPN io-gmail's own
/// when unset.
pub fn binding(config: &GmailConfig) -> GmailPimConfig {
    let layer = HttpLayer::default();

    GmailPimConfig {
        user_id: config.user_id.clone().unwrap_or_else(|| String::from("me")),
        alpn: config.alpn.clone().unwrap_or(layer.alpn),
        profile: Default::default(),
    }
}

/// Opens a host for the Gmail API on an app of its own, resolving its
/// proxy password, then its token, through `resolver`, its reads looking
/// at `shutdown`. Nothing is sent yet.
pub fn open(
    config: &GmailConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<GmailHost> {
    let app = App::from_view(view(config, resolver, shutdown)?);
    let token = resolved(Some(config.auth.token.clone()), resolver)?;
    let endpoint = PimEndpoint::new(binding(config), token);

    debug!("opening gmail connection");

    EndpointHost::open(app, endpoint)
}

/// Opens the connection and resolves the label, which proves the
/// transport, the token and that the label exists.
pub fn probe(config: &GmailConfig, resolver: &mut SecretResolver) -> Result<()> {
    let mut client = open(config, resolver, &Arc::default())?;
    let resolved = resolve_label(&mut client, &config.mailbox);
    resolved.map_err(|err| client.silenced(err))?;

    Ok(())
}

/// Watches the configured label by polling its history, until `shutdown`
/// is set.
///
/// `cursor` is how far the previous watch of the account read, which
/// this one reads from at once, and where it leaves its own.
///
/// `on_open` is called once the session is up and its collection read,
/// right before the first wait.
pub fn watch(
    config: &GmailConfig,
    interval: Option<Duration>,
    resolve: bool,
    cursor: &mut Option<String>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let interval = interval.unwrap_or(POLL_INTERVAL);
    let mut client = open(config, &mut SecretResolver::new(), shutdown)?;
    let armed = Watched::arm(&mut client, &config.mailbox, cursor.as_deref());
    let mut watched = armed.map_err(|err| client.silenced(err))?;
    let mut wait = cursor.is_none();

    *cursor = Some(watched.history.clone());
    on_open();

    while !shutdown.load(Ordering::SeqCst) {
        if wait && !poll::sleep(interval, shutdown) {
            break;
        }

        wait = true;

        poll::retried(
            &mut client,
            shutdown,
            || open(config, &mut SecretResolver::new(), shutdown),
            |client| {
                client.forget_silence();
                let round = watched.round(client, resolve, &mut on_event);
                round.map_err(|err| client.silenced(err))
            },
        )?;

        *cursor = Some(watched.history.clone());
    }

    Ok(())
}

/// The label the watch holds, and how far its history was read.
struct Watched {
    /// The label id every call speaks.
    label: String,
    /// The history cursor the next round reads from.
    history: String,
}

impl Watched {
    /// Resolves the label and takes the cursor changes are read from:
    /// `cursor` when a previous watch left one, the current one otherwise.
    fn arm(client: &mut GmailHost, name: &str, cursor: Option<&str>) -> Result<Self> {
        let label = resolve_label(client, name)?;
        let history = match cursor {
            Some(cursor) => String::from(cursor),
            None => current_history(client)?,
        };

        debug!("watching gmail label `{name}` from history {history}");

        Ok(Self { label, history })
    }

    /// Reads what moved since the cursor, reports it, and advances it.
    ///
    /// Nothing is reported until every request the round makes has
    /// answered, so a round failing part way leaves the cursor where it
    /// was, and can simply be run again.
    fn round(
        &mut self,
        client: &mut GmailHost,
        resolve: bool,
        on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
    ) -> Result<()> {
        // NOTE: nothing can say what moved since a cursor that cannot be
        // read from: the watch resumes from now rather than guessing.
        let Some((records, next)) = self.history(client)? else {
            self.history = current_history(client)?;
            return Ok(());
        };

        trace!("gmail history records: {}", records.len());

        let events = self.events(&records);
        let mut reported = Vec::with_capacity(events.len());

        for event in events {
            let summary = match &event {
                WatchEvent::ItemAdded { id, .. } if resolve => summary(client, id),
                _ => None,
            };
            reported.push((event, summary));
        }

        for (event, summary) in reported {
            on_event(event, summary);
        }

        self.history = next;

        Ok(())
    }

    /// Reads every history page since the cursor, with the cursor the
    /// next round reads from, or nothing when the cursor cannot be read
    /// from: expired, or listing without an end.
    fn history(&self, client: &mut GmailHost) -> Result<Option<(Vec<GmailHistory>, String)>> {
        let mut records = Vec::new();
        let mut page_token: Option<String> = None;

        for _ in 0..GMAIL_HISTORY_POLL_MAX_PAGES {
            let params = GmailHistoryListParams {
                start_history_id: &self.history,
                label_id: Some(&self.label),
                page_token: page_token.as_deref(),
                ..Default::default()
            };
            let page = match client.with(|app, session| app.gmail_history_list(session, &params)) {
                Ok(page) => page,
                // NOTE: a cursor older than Gmail keeps (about a week).
                Err(err) if err.is_history_expired() => {
                    warn!("gmail history expired, resuming from now");
                    return Ok(None);
                }
                Err(err) => return Err(err).context("cannot read the gmail history"),
            };

            records.extend(page.history);

            let asked = page_token.as_deref();
            let next = page.next_page_token;

            match history_step(asked, next, page.history_id, &self.history) {
                HistoryStep::Next(token) => page_token = Some(token),
                HistoryStep::Resume => break,
                HistoryStep::Done(next) => return Ok(Some((records, next))),
            }
        }

        warn!("gmail history lists without an end, resuming from now");

        Ok(None)
    }

    /// Reads history records as the events they stand for.
    fn events(&self, records: &[GmailHistory]) -> Vec<WatchEvent> {
        let domain = WatchDomain::Message;
        let mut events = Vec::new();

        for record in records {
            for added in &record.messages_added {
                if added.message.label_ids.contains(&self.label) {
                    let id = added.message.id.clone();
                    events.push(WatchEvent::ItemAdded { domain, id });
                }
            }

            for deleted in &record.messages_deleted {
                let id = deleted.message.id.clone();
                events.push(WatchEvent::ItemRemoved { domain, id });
            }

            for change in &record.labels_added {
                for label in &change.label_ids {
                    events.extend(self.label_event(&change.message, label, true));
                }
            }

            for change in &record.labels_removed {
                for label in &change.label_ids {
                    events.extend(self.label_event(&change.message, label, false));
                }
            }
        }

        events
    }

    /// What a label set on or taken off a message stands for.
    fn label_event(&self, message: &GmailMessage, label: &str, set: bool) -> Option<WatchEvent> {
        let domain = WatchDomain::Message;
        let id = message.id.clone();

        if label == self.label {
            return Some(if set {
                WatchEvent::ItemAdded { domain, id }
            } else {
                WatchEvent::ItemRemoved { domain, id }
            });
        }

        // NOTE: Gmail says what is unread, the shared vocabulary what is
        // seen, so `UNREAD` reads the other way round.
        let (flag, added) = match label {
            UNREAD => ("Seen", !set),
            STARRED => ("Flagged", set),
            _ => return None,
        };
        let flag = String::from(flag);

        Some(if added {
            WatchEvent::FlagAdded { domain, id, flag }
        } else {
            WatchEvent::FlagRemoved { domain, id, flag }
        })
    }
}

/// Reads an arrival's envelope from its headers, or nothing when the
/// message is already gone.
fn summary(client: &mut GmailHost, id: &str) -> Option<ItemSummary> {
    let format = GmailMessageFormat::Metadata;
    let get = |app: &mut App<'static>, session: &mut GmailSession| {
        app.gmail_message_get(session, id, format, ENVELOPE_HEADERS)
    };

    match client.with(get) {
        Ok(message) => Some(summarize(&message)),
        Err(err) => {
            warn!("cannot read the envelope of gmail message `{id}`: {err}");
            None
        }
    }
}

/// Folds a message's headers into what an arrival hook templates on.
fn summarize(message: &GmailMessage) -> ItemSummary {
    let header = |name| {
        message
            .payload
            .as_ref()
            .and_then(|payload| payload.header(name))
    };

    let (from_name, from_addr) = header("From").map(party).unwrap_or_default();
    let (to_name, to_addr) = header("To").map(party).unwrap_or_default();
    let subject =
        header("Subject").map(|subject| rfc2047::decode_text(subject.as_bytes()).into_owned());

    ItemSummary {
        from_name,
        from_addr,
        to_name,
        to_addr,
        subject,
        date: header("Date").map(String::from),
    }
}

/// Reads the first mailbox of an address list header into its name, RFC
/// 2047 encoded words decoded, and its address (RFC 5322 §3.4).
fn party(value: &str) -> (Option<String>, Option<String>) {
    let list = parse_addresses(value.as_bytes());
    let Some(mailbox) = list.first() else {
        return (None, None);
    };

    let name = mailbox.name.clone().filter(|name| !name.is_empty());
    (name, mailbox.address.clone())
}

/// What a history listing does once a page is read.
#[derive(Clone, Debug, Eq, PartialEq)]
enum HistoryStep {
    /// Read the page this token names.
    Next(String),
    /// Every page is read: the next round reads from this cursor.
    Done(String),
    /// The listing has no end: the watch resumes from now.
    Resume,
}

/// What a history listing does once the page `asked` (none for the first)
/// answered `next_page_token` and `history_id`, `cursor` being where the
/// round started: a page token handed back twice lists without an end, a
/// last page with no history id leaves the cursor where it was.
fn history_step(
    asked: Option<&str>,
    next_page_token: Option<String>,
    history_id: Option<String>,
    cursor: &str,
) -> HistoryStep {
    match next_page_token {
        Some(token) if asked != Some(token.as_str()) => HistoryStep::Next(token),
        Some(_) => HistoryStep::Resume,
        None => {
            let next = history_id.filter(|id| !id.is_empty());
            HistoryStep::Done(next.unwrap_or_else(|| cursor.to_owned()))
        }
    }
}

/// Resolves a label by name, case-insensitively, or by id.
fn resolve_label(client: &mut GmailHost, name: &str) -> Result<String> {
    let listed = client.with(|app, session| app.gmail_label_list(session));
    let listed = listed.context("cannot list gmail labels")?;

    find_label(listed.labels, name)
}

/// The id of the label of `labels` named `name`, case-insensitively, or
/// whose id it is, the mailbox not found otherwise.
fn find_label(labels: Vec<GmailLabel>, name: &str) -> Result<String> {
    labels
        .into_iter()
        .find(|label| label.id == name || label.name.eq_ignore_ascii_case(name))
        .map(|label| label.id)
        .ok_or_else(|| {
            let message = format!("Label `{name}` not found on Gmail");
            error::not_found(WatchDomain::Message, message)
        })
}

/// The history cursor as it stands now.
fn current_history(client: &mut GmailHost) -> Result<String> {
    client
        .with(|app, session| app.gmail_profile_get(session))
        .context("cannot read the gmail profile")?
        .history_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| anyhow!("Gmail returned no history cursor"))
}

/// The code of a Gmail refusal in an error chain ([`google_code`]).
pub(crate) fn refusal_code(cause: &(dyn std::error::Error + 'static)) -> Option<ErrorCode> {
    let GmailSendError::Api(err) = cause.downcast_ref::<GmailSendError>()? else {
        return None;
    };

    google_code(&GoogleAnswer {
        status: err.status,
        message: &err.message,
        reasons: &err.reasons,
        detail_reasons: &err.detail_reasons,
        google_status: err.google_status.as_deref(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anyhow::Error;
    use io_gmail::v1::{
        rest::history::{GmailHistoryLabel, GmailHistoryMessage},
        send::GmailApiError,
    };
    use pimalaya_config::secret::Secret;
    use secrecy::SecretString;
    use serde_json::from_str;

    use crate::{
        error::code,
        gmail::*,
        http_script::{self, OK},
    };

    /// The requests a scripted host was written, one string each.
    type Requests = Arc<Mutex<Vec<String>>>;

    fn client(bodies: &[&'static str]) -> (GmailHost, Requests) {
        let answers: Vec<_> = bodies.iter().map(|body| (OK, *body)).collect();
        scripted(&answers)
    }

    fn scripted(answers: &[(&'static str, &'static str)]) -> (GmailHost, Requests) {
        let (app, requests) = http_script::app(answers);
        let binding = GmailPimConfig {
            user_id: String::from("me"),
            alpn: HttpLayer::default().alpn,
            profile: Default::default(),
        };
        let token = Some(Secret::Raw(SecretString::from("token")));
        let mut client = EndpointHost::open(app, PimEndpoint::new(binding, token)).unwrap();
        client.with(|_, session| session.layer.probe = false);

        (client, requests)
    }

    /// The request line of every request written.
    fn seen(requests: &Requests) -> Vec<String> {
        let requests = requests.lock().unwrap();
        let lines = requests
            .iter()
            .map(|request| request.lines().next().unwrap_or_default());
        lines.map(String::from).collect()
    }

    fn watched() -> Watched {
        Watched {
            label: String::from("Label_7"),
            history: String::from("1"),
        }
    }

    #[test]
    fn a_watch_left_a_cursor_reads_what_moved_since() {
        let (mut client, requests) = client(&[
            r#"{"labels":[{"id":"Label_7","name":"Work"}]}"#,
            r#"{"history":[{"id":"43","messagesAdded":[{"message":{"id":"A","threadId":"A","labelIds":["Label_7"]}}]}],"historyId":"44"}"#,
        ]);

        let mut watched = Watched::arm(&mut client, "work", Some("42")).unwrap();
        let mut events = Vec::new();
        watched
            .round(&mut client, false, &mut |event, _| events.push(event))
            .unwrap();

        assert_eq!(
            vec![WatchEvent::ItemAdded {
                domain: WatchDomain::Message,
                id: String::from("A"),
            }],
            events
        );
        assert_eq!("44", watched.history);

        let seen = seen(&requests);
        assert_eq!(2, seen.len(), "{seen:?}");
        assert!(seen[1].contains("startHistoryId=42"), "{seen:?}");
    }

    /// A page token handed back twice lists without an end, which resumes
    /// from now; a new one reads the next page; the last page leaves the
    /// cursor at its history id, where the round started without one.
    #[test]
    fn a_history_listing_without_an_end_resumes_from_now() {
        let token = || Some(String::from("P"));
        let id = || Some(String::from("50"));

        assert_eq!(
            HistoryStep::Resume,
            history_step(Some("P"), token(), id(), "1")
        );

        let next = history_step(None, token(), id(), "1");
        assert_eq!(HistoryStep::Next(String::from("P")), next);

        let done = history_step(Some("P"), None, id(), "1");
        assert_eq!(HistoryStep::Done(String::from("50")), done);

        let kept = history_step(Some("P"), None, Some(String::new()), "1");
        assert_eq!(HistoryStep::Done(String::from("1")), kept);
    }

    fn message(id: &str, labels: &[&str]) -> GmailMessage {
        GmailMessage {
            id: String::from(id),
            label_ids: labels.iter().map(|label| String::from(*label)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_watched_label_moving_is_an_arrival_or_a_removal() {
        let record = GmailHistory {
            id: String::from("2"),
            messages: Vec::new(),
            messages_deleted: Vec::new(),
            labels_added: Vec::new(),
            messages_added: vec![
                GmailHistoryMessage {
                    message: message("A", &["Label_7"]),
                },
                GmailHistoryMessage {
                    message: message("B", &["INBOX"]),
                },
            ],
            labels_removed: vec![GmailHistoryLabel {
                message: message("C", &[]),
                label_ids: vec![String::from("Label_7")],
            }],
        };

        let events = watched().events(&[record]);
        let domain = WatchDomain::Message;

        assert_eq!(
            vec![
                WatchEvent::ItemAdded {
                    domain,
                    id: String::from("A"),
                },
                WatchEvent::ItemRemoved {
                    domain,
                    id: String::from("C"),
                },
            ],
            events
        );
    }

    /// Gmail says what is unread, so reading a message clears a label.
    #[test]
    fn unread_and_starred_are_the_shared_flags() {
        let watched = watched();
        let read = watched.label_event(&message("M", &[]), UNREAD, false);
        let starred = watched.label_event(&message("M", &[]), STARRED, true);
        let other = watched.label_event(&message("M", &[]), "IMPORTANT", true);

        assert!(
            matches!(read, Some(WatchEvent::FlagAdded { ref flag, .. }) if flag == "Seen"),
            "got {read:?}"
        );
        assert!(
            matches!(starred, Some(WatchEvent::FlagAdded { ref flag, .. }) if flag == "Flagged"),
            "got {starred:?}"
        );
        assert!(other.is_none());
    }

    #[test]
    fn a_header_party_splits_into_name_and_address() {
        assert_eq!(
            (
                Some(String::from("Alice Doe")),
                Some(String::from("alice@example.org"))
            ),
            party("\"Alice Doe\" <alice@example.org>")
        );
        assert_eq!(
            (None, Some(String::from("bob@example.org"))),
            party("bob@example.org")
        );
    }

    #[test]
    fn a_to_of_several_addresses_reads_as_its_first_and_names_decode() {
        let message: GmailMessage = from_str(
            r#"{"id":"A","payload":{"headers":[
                {"name":"Subject","value":"=?UTF-8?Q?R=C3=A9union?="},
                {"name":"From","value":"=?ISO-8859-1?Q?Andr=E9?= <andre@example.org>"},
                {"name":"To","value":"\"Doe, Jane\" <jane@example.org>, bob@example.org"}
            ]}}"#,
        )
        .unwrap();

        let summary = summarize(&message);

        assert_eq!(Some("Réunion"), summary.subject.as_deref());
        assert_eq!(Some("André"), summary.from_name.as_deref());
        assert_eq!(Some("andre@example.org"), summary.from_addr.as_deref());
        assert_eq!(Some("Doe, Jane"), summary.to_name.as_deref());
        assert_eq!(Some("jane@example.org"), summary.to_addr.as_deref());
    }

    /// The failure of a request Gmail answered `status` with `body`, as
    /// io-gmail reads it.
    fn refused(status: u16, body: &str) -> Error {
        let err = GmailApiError::parse(status, body.as_bytes());
        Error::new(GmailSendError::Api(Box::new(err)))
    }

    #[test]
    fn a_403_for_missing_scopes_is_permission_denied() {
        let err = refused(
            403,
            r#"{"error":{"code":403,"message":"Request had insufficient authentication scopes.","errors":[{"message":"Insufficient Permission","domain":"global","reason":"insufficientPermissions"}],"status":"PERMISSION_DENIED"}}"#,
        );

        assert_eq!(Some(ErrorCode::PermissionDenied), code(&err), "{err:#}");
    }

    #[test]
    fn a_429_or_a_403_naming_a_rate_limit_is_rate_limited() {
        let throttled = refused(
            429,
            r#"{"error":{"code":429,"message":"Too many concurrent requests for user","errors":[{"message":"Too many concurrent requests for user","domain":"global","reason":"rateLimitExceeded"}],"status":"RESOURCE_EXHAUSTED"}}"#,
        );
        let limited = refused(
            403,
            r#"{"error":{"code":403,"message":"User Rate Limit Exceeded","errors":[{"message":"User Rate Limit Exceeded","domain":"usageLimits","reason":"userRateLimitExceeded"}]}}"#,
        );

        let coded = code(&throttled);
        assert_eq!(Some(ErrorCode::RateLimited), coded, "{throttled:#}");
        assert_eq!(Some(ErrorCode::RateLimited), code(&limited), "{limited:#}");
    }

    /// A label the account lists under no name nor id is the mailbox
    /// not found; one listed is found by its name, whatever its case, or
    /// by its id.
    #[test]
    fn a_label_the_account_lacks_is_mailbox_not_found() {
        let labels = || {
            vec![GmailLabel {
                id: String::from("Label_7"),
                name: String::from("Work"),
                ..Default::default()
            }]
        };

        let err = find_label(labels(), "Archive").unwrap_err();
        assert_eq!(Some(ErrorCode::MailboxNotFound), code(&err), "{err:#}");

        assert_eq!("Label_7", find_label(labels(), "work").unwrap());
        assert_eq!("Label_7", find_label(labels(), "Label_7").unwrap());
    }
}
