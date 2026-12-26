//! # Google People
//!
//! The Google People backend: one contact group watched through
//! `people.connections.list` and its sync token.
//!
//! The People API has no addressbook, only groups a contact is a member
//! of, so the watched collection is a group (`myContacts` holding every
//! contact the account owns), and membership is read on every person the
//! feed names. The first listing enumerates the contacts and hands back a
//! sync token; every later one only what moved, a deleted contact marked
//! as such. An expired token (HTTP 410) enumerates again, read against
//! the picture.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Error, Result, anyhow};
use io_gpeople::pim::GpeoplePimConfig;
use io_gpeople::v1::{
    client::GpeopleRun,
    rest::{
        contact_groups::{
            GpeopleContactGroup, GpeopleGroupField, list::GpeopleContactGroupListParams,
        },
        people::{
            GpeoplePerson, GpeoplePersonField, connections::list::GpeopleConnectionListParams,
        },
    },
    send::GpeopleSendError,
};
use io_http::layer::HttpLayer;
use io_pim::endpoint::PimEndpoint;
use log::{debug, trace};
use pimalaya_config::secret::SecretResolver;

use crate::{
    app::{App, AppView, net::SILENCE},
    config::gpeople::GpeopleConfig,
    endpoint::{EndpointHost, resolved},
    error::{self, ErrorCode, GoogleAnswer, google_code},
    event::{ItemSummary, WatchDomain, WatchEvent},
    picture::{self, Item, Known},
    poll,
};

/// How long the watch waits between two polls.
const POLL_INTERVAL: Duration = Duration::from_secs(60);
/// How many contacts one listing page asks for, the API's ceiling.
const PERSON_PAGE: u32 = 1000;
/// What a listing reads of a person: its groups, and whether it is gone.
const PERSON_FIELDS: &[GpeoplePersonField] = &[
    GpeoplePersonField::Memberships,
    GpeoplePersonField::Metadata,
];
/// The prefix a contact group's resource name carries.
const GROUP_PREFIX: &str = "contactGroups/";
/// The collection naming every contact the account owns, whatever its
/// groups: the one address book a listing of the account gives.
const EVERY_CONTACT: &str = "contacts";

/// Carillon's host serving the People API.
pub type GpeopleHost = EndpointHost<GpeoplePimConfig>;

/// The view a People API session opens a connection with, its proxy
/// password resolved through `resolver`, its reads looking at `shutdown`
/// and waiting [`SILENCE`] at most.
fn view(
    config: &GpeopleConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<AppView> {
    let proxy = config.proxy.as_ref();
    AppView::new(&config.tls, proxy, resolver, shutdown, Some(SILENCE))
}

/// The binding of a `gpeople` block, the ALPN io-http's own when unset.
fn binding(config: &GpeopleConfig) -> GpeoplePimConfig {
    let layer = HttpLayer::default();

    GpeoplePimConfig {
        alpn: config.alpn.clone().unwrap_or(layer.alpn),
        profile: Default::default(),
    }
}

/// Opens a host for the People API on an app of its own, resolving its
/// proxy password, then its token, through `resolver`, its reads looking
/// at `shutdown`. Nothing is sent yet.
pub fn open(
    config: &GpeopleConfig,
    resolver: &mut SecretResolver,
    shutdown: &Arc<AtomicBool>,
) -> Result<GpeopleHost> {
    let app = App::from_view(view(config, resolver, shutdown)?);
    let token = resolved(Some(config.auth.token.clone()), resolver)?;
    let endpoint = PimEndpoint::new(binding(config), token);

    debug!("opening gpeople connection");

    EndpointHost::open(app, endpoint)
}

/// Opens the connection and resolves the group, which proves the
/// transport, the token and that the group exists.
pub fn probe(config: &GpeopleConfig, resolver: &mut SecretResolver) -> Result<()> {
    let mut client = open(config, resolver, &Arc::default())?;
    let read = read_one(&mut client, &config.addressbook);
    read.map_err(|err| client.silenced(err))
}

/// Resolves the group `name` and, for every contact, reads one page.
fn read_one(client: &mut GpeopleHost, name: &str) -> Result<()> {
    // NOTE: every contact resolves with no request, so a listing page is
    // what proves the token there.
    if resolve_group(client, name)?.is_none() {
        let params = GpeopleConnectionListParams {
            page_size: Some(1),
            ..Default::default()
        };
        client
            .with(|app, session| app.gpeople_connection_list(session, PERSON_FIELDS, &params))
            .context("cannot list google contacts")?;
    }

    Ok(())
}

/// Watches the configured group by polling the sync token, until
/// `shutdown` is set.
///
/// `on_open` is called once the session is up and its collection read,
/// right before the first wait.
pub fn watch(
    config: &GpeopleConfig,
    interval: Option<Duration>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let interval = interval.unwrap_or(POLL_INTERVAL);
    let mut client = open(config, &mut SecretResolver::new(), shutdown)?;
    let armed = Watched::arm(&mut client, &config.addressbook);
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

/// The group the watch holds a picture of.
struct Watched {
    /// The group's resource name, which a membership names it by, or
    /// `None` for every contact.
    group: Option<String>,
    /// What the group holds, as of `token`.
    known: Known,
    /// The sync token the next round reads from.
    token: String,
}

impl Watched {
    /// Resolves the group and reads what it holds, which is what a later
    /// change is a change against.
    fn arm(client: &mut GpeopleHost, name: &str) -> Result<Self> {
        let group = resolve_group(client, name)?;
        let (persons, token) = list(client, None)?;

        let mut watched = Self {
            group,
            known: Known::new(),
            token,
        };
        watched.known = watched.members(persons);

        debug!(
            "watching gpeople group `{name}` with {} contacts",
            watched.known.len()
        );

        Ok(watched)
    }

    /// Reads what moved since the token, reports it, and advances it.
    ///
    /// Nothing is reported until every page the round reads has answered,
    /// so a round failing part way leaves the picture and the token where
    /// they were, and can simply be run again.
    fn round(
        &mut self,
        client: &mut GpeopleHost,
        on_event: &mut impl FnMut(WatchEvent, Option<ItemSummary>),
    ) -> Result<()> {
        let events = match list(client, Some(&self.token)) {
            Ok((persons, token)) => {
                trace!("gpeople changed persons: {}", persons.len());
                self.token = token;
                self.apply(persons)
            }
            // NOTE: an expired token means the server's history no longer
            // reaches that far, so the contacts are enumerated again and
            // read against the picture, the gap reporting only what
            // actually differs.
            Err(err) if is_expired(&err) => {
                debug!("gpeople sync token expired, enumerating again");
                let (persons, token) = list(client, None)?;
                self.token = token;
                let fresh = self.members(persons);
                picture::rebase(&mut self.known, WatchDomain::Card, fresh)
            }
            Err(err) => return Err(err),
        };

        for event in events {
            on_event(event, None);
        }

        Ok(())
    }

    /// Reads changed persons against the picture: a deleted one, or one
    /// that left the group, is a removal.
    fn apply(&mut self, persons: Vec<GpeoplePerson>) -> Vec<WatchEvent> {
        let domain = WatchDomain::Card;
        let mut reported = Vec::new();

        for person in persons {
            let deleted = person
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.deleted)
                .unwrap_or(false);

            if deleted || !self.is_member(&person) {
                let id = person.resource_name;
                reported.extend(picture::remove(&mut self.known, domain, id));
                continue;
            }

            let item = item(&person);
            reported.extend(picture::touch(
                &mut self.known,
                domain,
                person.resource_name,
                item,
            ));
        }

        reported
    }

    /// The members of the group among a full listing.
    fn members(&self, persons: Vec<GpeoplePerson>) -> Known {
        persons
            .into_iter()
            .filter(|person| self.is_member(person))
            .map(|person| {
                let item = item(&person);
                (person.resource_name, item)
            })
            .collect()
    }

    /// Whether a person belongs to the watched group, which every
    /// contact does when no group is watched.
    fn is_member(&self, person: &GpeoplePerson) -> bool {
        let Some(watched) = &self.group else {
            return true;
        };

        person.memberships.iter().any(|membership| {
            membership
                .contact_group_membership
                .as_ref()
                .and_then(|group| group.contact_group_resource_name.as_deref())
                == Some(watched.as_str())
        })
    }
}

/// What the picture keeps of a person: its etag, which an edit moves.
fn item(person: &GpeoplePerson) -> Item {
    Item {
        version: Some(person.etag.clone()).filter(|etag| !etag.is_empty()),
        ..Default::default()
    }
}

/// Reads one listing to its end, every page of it, from `token` or from
/// scratch, with the token the next round reads from.
fn list(client: &mut GpeopleHost, token: Option<&str>) -> Result<(Vec<GpeoplePerson>, String)> {
    let mut persons = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let params = GpeopleConnectionListParams {
            page_size: Some(PERSON_PAGE),
            page_token: page_token.as_deref(),
            request_sync_token: true,
            sync_token: token,
            ..Default::default()
        };
        let page = client
            .with(|app, session| app.gpeople_connection_list(session, PERSON_FIELDS, &params))
            .context("cannot list google contacts")?;

        persons.extend(page.connections);

        match (page.next_page_token, page.next_sync_token) {
            (Some(next), _) => page_token = Some(next),
            (None, Some(next)) => return Ok((persons, next)),
            (None, None) => return Err(anyhow!("The People API returned no sync token")),
        }
    }
}

/// Resolves a contact group by its name, case-insensitively, or by its
/// resource name, with or without the `contactGroups/` prefix; `contacts`
/// names every contact rather than a group, `None`.
fn resolve_group(client: &mut GpeopleHost, name: &str) -> Result<Option<String>> {
    if name == EVERY_CONTACT {
        return Ok(None);
    }

    let mut page_token: Option<String> = None;

    loop {
        let params = GpeopleContactGroupListParams {
            page_token: page_token.as_deref(),
            ..Default::default()
        };
        let page = client
            .with(|app, session| {
                app.gpeople_contact_group_list(session, &[GpeopleGroupField::Name], &params)
            })
            .context("cannot list google contact groups")?;

        if let Some(group) = find_group(page.contact_groups, name) {
            return Ok(Some(group));
        }

        match page.next_page_token {
            Some(next) => page_token = Some(next),
            None => return Err(missing_group(name)),
        }
    }
}

/// The resource name of the group of `groups` named `name`,
/// case-insensitively, or whose resource name it is, with or without the
/// `contactGroups/` prefix.
fn find_group(groups: Vec<GpeopleContactGroup>, name: &str) -> Option<String> {
    let resource_name = match name.strip_prefix(GROUP_PREFIX) {
        Some(_) => name.to_string(),
        None => format!("{GROUP_PREFIX}{name}"),
    };

    let found = groups.into_iter().find(|group| {
        let named = |candidate: &Option<String>| {
            candidate
                .as_deref()
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
        };

        group.resource_name == resource_name || named(&group.name) || named(&group.formatted_name)
    });

    found.map(|group| group.resource_name)
}

/// The contact group `name` no page of the account lists, the addressbook
/// not found.
fn missing_group(name: &str) -> Error {
    let message = format!("Contact group `{name}` not found on Google People");
    error::not_found(WatchDomain::Card, message)
}

/// Whether a failure is the People API refusing an expired sync token
/// (HTTP 410).
fn is_expired(err: &Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<GpeopleSendError>(),
            Some(send) if send.status() == Some(410)
        )
    })
}

/// The code of a Google People refusal in an error chain ([`google_code`]).
pub(crate) fn refusal_code(cause: &(dyn std::error::Error + 'static)) -> Option<ErrorCode> {
    let GpeopleSendError::Api(err) = cause.downcast_ref::<GpeopleSendError>()? else {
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
    use io_gpeople::v1::rest::people::{
        GpeopleContactGroupMembership, GpeopleMembership, GpeoplePersonMetadata,
    };
    use io_gpeople::v1::send::GpeopleApiError;

    use crate::{error::code, gpeople::*};

    /// The failure of a request the People API answered `status` with
    /// `body`, as io-gpeople reads it.
    fn refused(status: u16, body: &str) -> Error {
        let err = GpeopleApiError::parse(status, body.as_bytes());
        Error::new(GpeopleSendError::Api(Box::new(err)))
    }

    #[test]
    fn a_403_refusing_the_contacts_is_permission_denied() {
        let err = refused(
            403,
            r#"{"error":{"code":403,"message":"Request had insufficient authentication scopes.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT","domain":"googleapis.com"}]}}"#,
        );

        assert_eq!(Some(ErrorCode::PermissionDenied), code(&err), "{err:#}");
    }

    /// The People API names a rate limit in `error.details[]` rather than
    /// `error.errors[]`, on a 429 or on a 403.
    #[test]
    fn a_429_or_a_403_naming_a_rate_limit_is_rate_limited() {
        let throttled = refused(
            429,
            r#"{"error":{"code":429,"message":"Quota exceeded for quota metric 'Read requests' and limit 'Read requests per minute per user' of service 'people.googleapis.com'.","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"RATE_LIMIT_EXCEEDED","domain":"googleapis.com"}]}}"#,
        );
        let limited = refused(
            403,
            r#"{"error":{"code":403,"message":"Request refused.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"RATE_LIMIT_EXCEEDED","domain":"googleapis.com"}]}}"#,
        );

        assert_eq!(
            Some(ErrorCode::RateLimited),
            code(&throttled),
            "{throttled:#}"
        );
        assert_eq!(Some(ErrorCode::RateLimited), code(&limited), "{limited:#}");
    }

    fn person(id: &str, etag: &str, groups: &[&str]) -> GpeoplePerson {
        let memberships = groups
            .iter()
            .map(|group| GpeopleMembership {
                contact_group_membership: Some(GpeopleContactGroupMembership {
                    contact_group_resource_name: Some(format!("{GROUP_PREFIX}{group}")),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .collect();

        GpeoplePerson {
            resource_name: format!("people/{id}"),
            etag: String::from(etag),
            memberships,
            ..Default::default()
        }
    }

    fn watched() -> Watched {
        Watched {
            group: Some(String::from("contactGroups/myContacts")),
            known: Known::new(),
            token: String::new(),
        }
    }

    /// `contacts` is the one address book a listing gives, every contact.
    #[test]
    fn every_contact_is_pictured_when_no_group_is_watched() {
        let mut watched = watched();
        watched.group = None;
        let known = watched.members(vec![
            person("a", "1", &["myContacts"]),
            person("b", "1", &[]),
        ]);

        assert_eq!(
            vec!["people/a", "people/b"],
            known.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn only_the_group_s_members_are_pictured() {
        let watched = watched();
        let known = watched.members(vec![
            person("a", "1", &["myContacts"]),
            person("b", "1", &["friends"]),
        ]);

        assert_eq!(vec!["people/a"], known.keys().collect::<Vec<_>>());
    }

    #[test]
    fn leaving_the_group_or_being_deleted_is_a_removal() {
        let mut watched = watched();
        watched.known = watched.members(vec![
            person("a", "1", &["myContacts"]),
            person("b", "1", &["myContacts"]),
        ]);

        let mut deleted = person("b", "2", &[]);
        deleted.metadata = Some(GpeoplePersonMetadata {
            deleted: Some(true),
            ..Default::default()
        });

        let events = watched.apply(vec![person("a", "2", &["friends"]), deleted]);

        assert_eq!(2, events.len());
        assert!(
            events
                .iter()
                .all(|event| matches!(event, WatchEvent::ItemRemoved { .. }))
        );
        assert!(watched.known.is_empty());
    }

    /// A contact group the account lists under no name nor resource name
    /// is the addressbook not found; one listed is found by its name,
    /// whatever its case, or by its resource name, with or without its
    /// prefix.
    #[test]
    fn a_group_the_account_lacks_is_addressbook_not_found() {
        let listed = || {
            vec![GpeopleContactGroup {
                resource_name: String::from("contactGroups/friends"),
                name: Some(String::from("Friends")),
                ..Default::default()
            }]
        };

        assert_eq!(None, find_group(listed(), "work"));
        let err = missing_group("work");
        assert_eq!(Some(ErrorCode::AddressbookNotFound), code(&err), "{err:#}");

        let friends = Some(String::from("contactGroups/friends"));
        assert_eq!(friends, find_group(listed(), "FRIENDS"));
        assert_eq!(friends, find_group(listed(), "friends"));
        assert_eq!(friends, find_group(listed(), "contactGroups/friends"));
    }
}
