//! # Google Calendar
//!
//! The Google Calendar backend: one calendar watched through
//! `events.list` and its sync token.
//!
//! The first listing enumerates the calendar, one item per lone event or
//! series, and hands back a sync token; every later one only what moved,
//! a deleted event arriving as cancelled. An expired token (HTTP 410)
//! enumerates again, read against the picture. An event's etag moves on
//! every edit, which is what tells an edit apart from a feed naming an
//! event it did not change.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Error, Result, anyhow};
use io_gcal::pim::GcalPimConfig;
use io_gcal::v3::{
    client::GcalRun,
    rest::{
        calendar_list::list::GcalCalendarListEntryListParams,
        events::{GcalEvent, GcalEventStatus, list::GcalEventListParams},
    },
    send::GcalSendError,
};
use io_http::layer::HttpLayer;
use io_pim::endpoint::PimEndpoint;
use log::{debug, trace};
use pimalaya_config::secret::SecretResolver;

use crate::{
    app::{App, AppView, net::SILENCE},
    config::gcal::GcalConfig,
    endpoint::{EndpointHost, resolved},
    error::{self, ErrorCode, GoogleAnswer, google_code},
    event::{ItemSummary, WatchDomain, WatchEvent},
    picture::{self, Item, Known},
    poll,
};

/// How long the watch waits between two polls.
const POLL_INTERVAL: Duration = Duration::from_secs(60);
/// How many events one listing page asks for, the API's ceiling.
const EVENT_PAGE: u32 = 2500;
/// The calendar every account has, which needs no listing to find.
const PRIMARY: &str = "primary";

/// Carillon's host serving the Calendar API.
pub type GcalHost = EndpointHost<GcalPimConfig>;

/// The view a Calendar API session opens a connection with, its proxy
/// password resolved through `resolver`, its reads looking at `shutdown`
/// and waiting [`SILENCE`] at most.
fn view(
    config: &GcalConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<AppView> {
    let proxy = config.proxy.as_ref();
    AppView::new(&config.tls, proxy, resolver, shutdown, Some(SILENCE))
}

/// The binding of a `gcal` block, the ALPN io-http's own when unset.
fn binding(config: &GcalConfig) -> GcalPimConfig {
    let layer = HttpLayer::default();

    GcalPimConfig {
        alpn: config.alpn.clone().unwrap_or(layer.alpn),
        profile: Default::default(),
    }
}

/// Opens a host for the Calendar API on an app of its own, resolving its
/// proxy password, then its token, through `resolver`, its reads looking
/// at `shutdown`. Nothing is sent yet.
pub fn open(
    config: &GcalConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<GcalHost> {
    let app = App::from_view(view(config, resolver, shutdown)?);
    let token = resolved(Some(config.auth.token.clone()), resolver)?;
    let endpoint = PimEndpoint::new(binding(config), token);

    debug!("opening gcal connection");

    EndpointHost::open(app, endpoint)
}

/// Opens the connection, resolves the calendar and reads one page of it,
/// which proves the transport, the token and that the calendar exists.
///
/// The read is what proves the token: `primary` resolves with no request.
pub fn probe(config: &GcalConfig, resolver: &mut SecretResolver) -> Result<()> {
    let mut client = open(config, resolver, &Arc::default())?;
    let read = read_one(&mut client, &config.calendar);
    read.map_err(|err| client.silenced(err))
}

/// Resolves the calendar `name` and reads one event of it.
fn read_one(client: &mut GcalHost, name: &str) -> Result<()> {
    let id = resolve_calendar(client, name)?;
    let params = GcalEventListParams {
        max_results: Some(1),
        ..Default::default()
    };

    client
        .with(|app, session| app.gcal_event_list(session, &id, &params))
        .context("cannot read the watched calendar")?;

    Ok(())
}

/// Watches the configured calendar by polling its sync token, until
/// `shutdown` is set.
///
/// `on_open` is called once the session is up and its collection read,
/// right before the first wait.
pub fn watch(
    config: &GcalConfig,
    interval: Option<Duration>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let interval = interval.unwrap_or(POLL_INTERVAL);
    let mut client = open(config, &mut SecretResolver::new(), shutdown)?;
    let armed = Watched::arm(&mut client, &config.calendar);
    let mut watched = armed.map_err(|err| client.silenced(err))?;
    on_open();

    while !shutdown.load(Ordering::SeqCst) {
        if !poll::sleep(interval, shutdown) {
            break;
        }

        poll::retried(
            &mut client,
            shutdown,
            || open(config, &mut SecretResolver::new(), shutdown),
            |client| {
                client.forget_silence();
                let round = watched.round(client, &mut on_event);
                round.map_err(|err| client.silenced(err))
            },
        )?;
    }

    Ok(())
}

/// The calendar the watch holds a picture of.
struct Watched {
    /// The calendar id every call speaks.
    id: String,
    /// What the calendar holds, as of `token`.
    known: Known,
    /// The sync token the next round reads from.
    token: String,
}

impl Watched {
    /// Resolves the calendar and reads what it holds, which is what a
    /// later change is a change against.
    fn arm(client: &mut GcalHost, name: &str) -> Result<Self> {
        let id = resolve_calendar(client, name)?;
        let (events, token) = list(client, &id, None)?;
        let known = events.into_iter().filter_map(entry).collect::<Known>();

        debug!(
            "watching gcal calendar `{name}` with {} events",
            known.len()
        );

        Ok(Self { id, known, token })
    }

    /// Reads what moved since the token, reports it, and advances it.
    ///
    /// Nothing is reported until every page the round reads has answered,
    /// so a round failing part way leaves the picture and the token where
    /// they were, and can simply be run again.
    fn round(
        &mut self,
        client: &mut GcalHost,
        on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
    ) -> Result<()> {
        let domain = WatchDomain::Event;

        let events = match list(client, &self.id, Some(&self.token)) {
            Ok((events, token)) => {
                trace!("gcal changed events: {}", events.len());
                self.token = token;
                self.apply(events)
            }
            // NOTE: an expired token means the server's history no longer
            // reaches that far, so the calendar is enumerated again and
            // read against the picture, the gap reporting only what
            // actually differs.
            Err(err) if is_expired(&err) => {
                debug!("gcal sync token expired, enumerating again");
                let (events, token) = list(client, &self.id, None)?;
                self.token = token;
                let fresh = events.into_iter().filter_map(entry).collect();
                picture::rebase(&mut self.known, domain, fresh)
            }
            Err(err) => return Err(err),
        };

        for event in events {
            on_event(event, None);
        }

        Ok(())
    }

    /// Reads changed events against the picture, a cancelled one being a
    /// deletion.
    fn apply(&mut self, events: Vec<GcalEvent>) -> Vec<WatchEvent> {
        let domain = WatchDomain::Event;
        let mut reported = Vec::new();

        for event in events {
            let Some(id) = event.id.clone() else {
                continue;
            };

            if event.status == Some(GcalEventStatus::Cancelled) {
                reported.extend(picture::remove(&mut self.known, domain, id));
                continue;
            }

            let item = Item {
                version: event.etag,
                ..Default::default()
            };
            reported.extend(picture::touch(&mut self.known, domain, id, item));
        }

        reported
    }
}

/// Reads one listing to its end, every page of it, from `token` or from
/// scratch, with the token the next round reads from.
fn list(
    client: &mut GcalHost,
    calendar: &str,
    token: Option<&str>,
) -> Result<(Vec<GcalEvent>, String)> {
    let mut events = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let params = GcalEventListParams {
            max_results: Some(EVENT_PAGE),
            page_token: page_token.as_deref(),
            sync_token: token,
            ..Default::default()
        };
        let page = client
            .with(|app, session| app.gcal_event_list(session, calendar, &params))
            .context("cannot list the watched calendar")?;

        events.extend(page.items);

        match (page.next_page_token, page.next_sync_token) {
            (Some(next), _) => page_token = Some(next),
            (None, Some(next)) => return Ok((events, next)),
            (None, None) => return Err(anyhow!("The Calendar API returned no sync token")),
        }
    }
}

/// What the picture keeps of a listed event, none for a cancelled one: a
/// full listing names only what stands.
fn entry(event: GcalEvent) -> Option<(String, Item)> {
    if event.status == Some(GcalEventStatus::Cancelled) {
        return None;
    }

    let item = Item {
        version: event.etag,
        ..Default::default()
    };

    Some((event.id?, item))
}

/// Resolves a calendar by its summary, case-insensitively, or by id,
/// `primary` needing no listing.
fn resolve_calendar(client: &mut GcalHost, name: &str) -> Result<String> {
    if name == PRIMARY {
        return Ok(String::from(PRIMARY));
    }

    find_calendar(calendars(client)?, name)
}

/// The id of the calendar of `calendars`, each by id and summary, whose
/// summary is `name`, case-insensitively, or whose id it is, the calendar
/// not found otherwise.
fn find_calendar(calendars: Vec<(String, String)>, name: &str) -> Result<String> {
    calendars
        .into_iter()
        .find(|(id, summary)| id == name || summary.eq_ignore_ascii_case(name))
        .map(|(id, _)| id)
        .ok_or_else(|| {
            let message = format!("Calendar `{name}` not found on Google Calendar");
            error::not_found(WatchDomain::Event, message)
        })
}

/// Lists the account's calendars, each by id and by the summary it shows
/// under, the account's own override first.
pub fn calendars(client: &mut GcalHost) -> Result<Vec<(String, String)>> {
    let mut calendars = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let params = GcalCalendarListEntryListParams {
            page_token: page_token.as_deref(),
            ..Default::default()
        };
        let page = client
            .with(|app, session| app.gcal_calendar_list_entry_list(session, &params))
            .context("cannot list google calendars")?;

        calendars.extend(page.items.into_iter().filter_map(|entry| {
            let summary = entry.summary_override.or(entry.summary).unwrap_or_default();
            Some((entry.id?, summary))
        }));

        match page.next_page_token {
            Some(next) => page_token = Some(next),
            None => return Ok(calendars),
        }
    }
}

/// Whether a failure is the Calendar API refusing an expired sync token.
fn is_expired(err: &Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<GcalSendError>(),
            Some(send) if send.is_sync_token_expired()
        )
    })
}

/// The code of a Google Calendar refusal in an error chain ([`google_code`]).
pub(crate) fn refusal_code(cause: &(dyn std::error::Error + 'static)) -> Option<ErrorCode> {
    let GcalSendError::Api(err) = cause.downcast_ref::<GcalSendError>()? else {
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
    use anyhow::Error;
    use io_gcal::v3::send::GcalApiError;

    use crate::{error::code, gcal::*};

    /// The failure of a request the Calendar API answered `status` with
    /// `body`, as io-gcal reads it.
    fn refused(status: u16, body: &str) -> Error {
        let err = GcalApiError::parse(status, body.as_bytes());
        Error::new(GcalSendError::Api(Box::new(err)))
    }

    #[test]
    fn a_403_refusing_the_calendar_is_permission_denied() {
        let err = refused(
            403,
            r#"{"error":{"code":403,"message":"The caller does not have permission","errors":[{"message":"The caller does not have permission","domain":"global","reason":"forbidden"}],"status":"PERMISSION_DENIED"}}"#,
        );

        assert_eq!(Some(ErrorCode::PermissionDenied), code(&err), "{err:#}");
    }

    #[test]
    fn a_429_or_a_403_naming_a_rate_limit_is_rate_limited() {
        let throttled = refused(
            429,
            r#"{"error":{"code":429,"message":"Rate Limit Exceeded","errors":[{"message":"Rate Limit Exceeded","domain":"usageLimits","reason":"rateLimitExceeded"}]}}"#,
        );
        let limited = refused(
            403,
            r#"{"error":{"code":403,"message":"Calendar usage limits exceeded.","errors":[{"message":"Calendar usage limits exceeded.","domain":"usageLimits","reason":"quotaExceeded"}]}}"#,
        );

        assert_eq!(
            Some(ErrorCode::RateLimited),
            code(&throttled),
            "{throttled:#}"
        );
        assert_eq!(Some(ErrorCode::RateLimited), code(&limited), "{limited:#}");
    }

    fn event(id: &str, etag: &str, status: Option<GcalEventStatus>) -> GcalEvent {
        GcalEvent {
            id: Some(String::from(id)),
            etag: Some(String::from(etag)),
            status,
            ..Default::default()
        }
    }

    #[test]
    fn a_cancelled_event_is_a_deletion_and_an_etag_move_an_edit() {
        let mut watched = Watched {
            id: String::from(PRIMARY),
            known: [event("A", "1", None), event("B", "1", None)]
                .into_iter()
                .filter_map(entry)
                .collect(),
            token: String::new(),
        };

        let events = watched.apply(vec![
            event("A", "2", Some(GcalEventStatus::Confirmed)),
            event("B", "1", Some(GcalEventStatus::Cancelled)),
            event("C", "1", None),
            // NOTE: a cancelled instance of a series the picture never
            // held is not news.
            event("D", "1", Some(GcalEventStatus::Cancelled)),
        ]);

        let domain = WatchDomain::Event;
        assert_eq!(
            vec![
                WatchEvent::ItemChanged {
                    domain,
                    id: String::from("A"),
                },
                WatchEvent::ItemRemoved {
                    domain,
                    id: String::from("B"),
                },
                WatchEvent::ItemAdded {
                    domain,
                    id: String::from("C"),
                },
            ],
            events
        );
    }

    /// A calendar the account lists under no summary nor id is the
    /// calendar not found; one listed is found by its summary, whatever its
    /// case, or by its id.
    #[test]
    fn a_calendar_the_account_lacks_is_calendar_not_found() {
        let listed = || vec![(String::from("primary@example.org"), String::from("Alice"))];

        let err = find_calendar(listed(), "work").unwrap_err();
        assert_eq!(Some(ErrorCode::CalendarNotFound), code(&err), "{err:#}");

        let alice = find_calendar(listed(), "alice").unwrap();
        assert_eq!("primary@example.org", alice);
        let by_id = find_calendar(listed(), "primary@example.org").unwrap();
        assert_eq!("primary@example.org", by_id);
    }
}
