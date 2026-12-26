//! # Maildir
//!
//! The Maildir backend: a poll that diffs the mailbox against what it
//! last saw.
//!
//! A Maildir has no notification channel, so the watch re-lists it on an
//! interval. The listing is file names only, never bodies, so a poll
//! costs one directory read, and the flag letters live in those names.
//!
//! They are reported under their shared names, so one filter
//! (`flags = ["Seen"]`) fires on every backend.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Error, Result};
use io_free::run::Run;
use io_maildir::{
    client::{MaildirRun, MaildirSession},
    flag::{MaildirFlag, MaildirFlags},
    maildir::{
        Maildir,
        load::{MaildirLoadError, maildir_load},
    },
    path::MaildirPath,
    pim::MaildirPimConfig,
};
use log::{debug, trace};

use crate::{
    app::{self, App},
    config::maildir::MaildirConfig,
    error,
    event::{ItemSummary, WatchDomain, WatchEvent},
    poll,
};

/// How long the watch sleeps between two listings, unless the config says
/// otherwise; short, a directory read being cheap.
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Watches `collection` under the configured root until `shutdown` is
/// set, calling `on_event` for every change.
///
/// The first listing is the baseline and reports nothing, a message
/// already there not being news.
///
/// `on_open` is called once the session is up and its collection read,
/// right before the first wait.
pub fn watch(
    config: &MaildirConfig,
    collection: &str,
    interval: Option<Duration>,
    shutdown: &Arc<AtomicBool>,
    on_open: impl FnOnce(),
    mut on_event: impl FnMut(WatchEvent, Option<ItemSummary>),
) -> Result<()> {
    let mut host = MaildirHost {
        app: app::boot(),
        binding: binding(config),
    };
    let maildir = resolve(&mut host, collection)?;
    let interval = interval.unwrap_or(POLL_INTERVAL);

    let mut seen = list(&mut host, &maildir)?;
    debug!("watching maildir with {} entries", seen.len());
    on_open();

    while !shutdown.load(Ordering::SeqCst) {
        if !poll::sleep(interval, shutdown) {
            break;
        }

        let current = match list(&mut host, &maildir) {
            Ok(current) => current,
            // NOTE: a transient read failure (a rename mid-listing, a
            // mount hiccup) must not end the watch, the next poll
            // re-reading the whole mailbox anyway.
            Err(err) => {
                debug!("maildir listing failed, retrying next poll: {err:#}");
                continue;
            }
        };

        for event in diff(&seen, &current) {
            on_event(event, None);
        }

        seen = current;
    }

    Ok(())
}

/// Opens `collection` under the configured root and lists it once, as a
/// watch does before its first wait, for `account check`.
pub fn probe(config: &MaildirConfig, collection: &str) -> Result<()> {
    let mut host = MaildirHost {
        app: app::boot(),
        binding: binding(config),
    };
    let maildir = resolve(&mut host, collection)?;
    list(&mut host, &maildir)?;
    Ok(())
}

/// The binding of a `maildir` block: the store rooted at its root in fs
/// layout, its info separator the colon, and `;` on Windows, whose
/// filesystems reserve the colon, with io-maildir's default options.
pub fn binding(config: &MaildirConfig) -> MaildirPimConfig {
    let MaildirSession { store, options } = MaildirSession::new(config.root.clone());
    MaildirPimConfig { store, options }
}

/// The binding of one Maildir store and the app its operations run on,
/// io-fs-std's file system module answering io-maildir's requests. The
/// binding opens no session, so none is kept.
struct MaildirHost {
    app: App<'static>,
    binding: MaildirPimConfig,
}

/// Lists the mailbox as message id to flag names.
fn list(host: &mut MaildirHost, maildir: &Maildir) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let entries = host
        .app
        .maildir_entry_list(maildir)
        .context("cannot list maildir entries")?;

    let listed = entries
        .into_iter()
        .filter_map(|entry| {
            let id = entry.id()?.to_string();
            Some((id, render_flags(&entry.flags())))
        })
        .collect();

    trace!("listed maildir entries: {listed:?}");

    Ok(listed)
}

/// Reports what changed between two listings.
fn diff(
    before: &BTreeMap<String, BTreeSet<String>>,
    after: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<WatchEvent> {
    let mut events = Vec::new();

    for id in before.keys() {
        if !after.contains_key(id) {
            events.push(WatchEvent::ItemRemoved {
                domain: WatchDomain::Message,
                id: id.clone(),
            });
        }
    }

    for (id, flags) in after {
        let Some(before) = before.get(id) else {
            events.push(WatchEvent::ItemAdded {
                domain: WatchDomain::Message,
                id: id.clone(),
            });
            continue;
        };

        // NOTE: one event per flag, so a hook knows which flag it fired
        // for.
        for flag in flags.difference(before) {
            events.push(WatchEvent::FlagAdded {
                domain: WatchDomain::Message,
                id: id.clone(),
                flag: flag.clone(),
            });
        }

        for flag in before.difference(flags) {
            events.push(WatchEvent::FlagRemoved {
                domain: WatchDomain::Message,
                id: id.clone(),
                flag: flag.clone(),
            });
        }
    }

    events
}

/// Resolves the watched mailbox through the store, so the layout and the
/// validation are io-maildir's rather than a hand-joined path.
fn resolve(host: &mut MaildirHost, collection: &str) -> Result<Maildir> {
    // NOTE: the empty path is the store root, which is the mailbox a
    // flat Maildir holds; `.` is how a config says so readably.
    let name = match collection {
        "." | "INBOX" => "",
        collection => collection,
    };

    // NOTE: resolving through io-maildir's `maildir_load` applies the
    // store's layout (dot-prefixed flat names under Maildir++, nested
    // directories otherwise) and turns a wrong name into an error rather
    // than a listing that stays empty forever.
    let store = &host.binding.store;
    let name = MaildirPath::from(name);

    match host.app.run(|io| maildir_load(io, store, &name)) {
        Ok(maildir) => Ok(maildir),
        Err(err @ MaildirLoadError::NotDir(_)) => {
            let err = Error::new(err).context(format!("Cannot find maildir `{collection}`"));
            Err(error::not_found_from(WatchDomain::Message, err))
        }
        Err(err) => Err(err).with_context(|| format!("Cannot open maildir `{collection}`")),
    }
}

/// Renders Maildir flags under the names a hook filter matches, so a
/// filter written for IMAP fires here too.
fn render_flags(flags: &MaildirFlags) -> BTreeSet<String> {
    flags
        .iter()
        .map(|flag| match flag {
            MaildirFlag::Passed => String::from("Passed"),
            MaildirFlag::Replied => String::from("Answered"),
            MaildirFlag::Seen => String::from("Seen"),
            MaildirFlag::Trashed => String::from("Deleted"),
            MaildirFlag::Draft => String::from("Draft"),
            MaildirFlag::Flagged => String::from("Flagged"),
            MaildirFlag::Keyword(keyword) => keyword.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use tempfile::TempDir;

    use crate::{
        error::{ErrorCode, code},
        maildir::*,
    };

    /// A host over the store rooted at `root`, as a watch builds it.
    fn host(root: &Path) -> MaildirHost {
        let MaildirSession { store, options } = MaildirSession::new(root.to_path_buf());

        MaildirHost {
            app: app::boot(),
            binding: MaildirPimConfig { store, options },
        }
    }

    /// Builds a Maildir at `path`, with the three subdirectories a
    /// listing needs.
    fn maildir(path: &Path) {
        for sub in ["cur", "new", "tmp"] {
            fs::create_dir_all(path.join(sub)).expect("maildir subdirectory");
        }
    }

    /// Writes an entry into one of the Maildir subdirectories, named
    /// the way a delivering agent would.
    fn entry(path: &Path, sub: &str, name: &str) {
        fs::write(path.join(sub).join(name), b"body").expect("maildir entry");
    }

    fn listing(pairs: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        pairs
            .iter()
            .map(|(id, flags)| {
                let flags = flags.iter().map(|flag| flag.to_string()).collect();
                (id.to_string(), flags)
            })
            .collect()
    }

    #[test]
    fn an_arrival_and_a_departure_are_reported() {
        let before = listing(&[("kept", &[]), ("gone", &[])]);
        let after = listing(&[("kept", &[]), ("new", &[])]);

        assert_eq!(
            vec![
                WatchEvent::ItemRemoved {
                    domain: WatchDomain::Message,
                    id: String::from("gone"),
                },
                WatchEvent::ItemAdded {
                    domain: WatchDomain::Message,
                    id: String::from("new"),
                },
            ],
            diff(&before, &after),
        );
    }

    #[test]
    fn a_flag_moving_either_way_is_reported() {
        let before = listing(&[("one", &["Flagged"])]);
        let after = listing(&[("one", &["Seen"])]);

        let events = diff(&before, &after);
        assert_eq!(2, events.len(), "got {events:?}");

        let WatchEvent::FlagAdded { flag, .. } = &events[0] else {
            panic!("expected FlagAdded, got {:?}", events[0]);
        };
        assert_eq!("Seen", flag);

        let WatchEvent::FlagRemoved { flag, .. } = &events[1] else {
            panic!("expected FlagRemoved, got {:?}", events[1]);
        };
        assert_eq!("Flagged", flag);
    }

    #[test]
    fn an_unchanged_mailbox_reports_nothing() {
        let listed = listing(&[("one", &["Seen"]), ("two", &[])]);

        assert!(diff(&listed, &listed).is_empty());
    }

    /// The regression this file exists for: a subfolder resolves through
    /// the store, and a wrong name fails rather than listing nothing.
    #[test]
    fn a_subfolder_resolves_through_the_store() {
        let root = TempDir::new().expect("temp dir");
        maildir(root.path());
        maildir(&root.path().join("Archive"));
        entry(root.path(), "new", "1700000000.a.host");
        entry(&root.path().join("Archive"), "cur", "1700000001.b.host:2,S");

        let mut host = host(root.path());

        let inbox = resolve(&mut host, "INBOX").expect("inbox resolves");
        let listed = list(&mut host, &inbox).expect("inbox lists");
        assert_eq!(vec!["1700000000.a.host"], listed.keys().collect::<Vec<_>>());

        let archive = resolve(&mut host, "Archive").expect("subfolder resolves");
        let listed = list(&mut host, &archive).expect("subfolder lists");
        assert_eq!(
            vec![&BTreeSet::from([String::from("Seen")])],
            listed.values().collect::<Vec<_>>(),
        );

        let err = resolve(&mut host, "Nope").expect_err("unknown mailbox fails");
        assert!(format!("{err:#}").contains("Nope"), "got {err:#}");
        let coded = code(&err);
        assert_eq!(Some(ErrorCode::MailboxNotFound), coded, "got {err:#}");
    }

    /// Reading a message moves its file from `new` to `cur` and appends
    /// the `S` letter, keeping the name before `:2,`.
    ///
    /// The watch must see one flag change, not a departure and an arrival.
    #[test]
    fn reading_a_message_is_a_flag_change_not_a_move() {
        let root = TempDir::new().expect("temp dir");
        maildir(root.path());
        entry(root.path(), "new", "1700000000.a.host");

        let mut host = host(root.path());
        let maildir = resolve(&mut host, ".").expect("root resolves");
        let before = list(&mut host, &maildir).expect("first listing");

        fs::rename(
            root.path().join("new").join("1700000000.a.host"),
            root.path().join("cur").join("1700000000.a.host:2,S"),
        )
        .expect("mark as read");

        let after = list(&mut host, &maildir).expect("second listing");
        let events = diff(&before, &after);

        assert_eq!(
            vec![WatchEvent::FlagAdded {
                domain: WatchDomain::Message,
                id: String::from("1700000000.a.host"),
                flag: String::from("Seen"),
            }],
            events,
        );
    }
}
