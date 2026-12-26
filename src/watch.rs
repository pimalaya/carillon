//! # Watch
//!
//! The `carillon watch` command, watching accounts and firing their hooks
//! on every change until a termination signal.
//!
//! Bare `watch` takes every configured account at once, one thread each
//! under a single shared shutdown, `-a/--account` narrowing it to one.
//! What an account watches is its own collection, so there is nothing to
//! override on the command line.
//!
//! One account is one thread, and that thread is [`watch_account`], so
//! backend selection, reconnect backoff and envelope resolution all fail
//! inside it: a failure ends the session, never the process, and one
//! unreachable server cannot stop the other accounts watching.
//!
//! What the threads observe reaches the command's own thread as events,
//! which alone prints them, then the result once a signal asked it to
//! stop: pimalaya-cli's `Shutdown` turns the first signal into a request
//! the command reads, a second one ending the process. A backend the
//! build leaves out fails the session of its account coded
//! `backend-not-built` and stops that account for the run, no retry
//! building it; with no account left, the command fails with it.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(firing)]
use std::sync::{Mutex, PoisonError};

#[cfg(any(feature = "imap", feature = "jmap"))]
use anyhow::Error;
use anyhow::{Result, bail};
#[cfg(firing)]
use ceichas::{timer::CeichasTimer, waker::CeichasWaker};
use clap::Parser;
#[cfg(feature = "imap")]
use io_imap::watch::ImapMailboxWatchState;
#[cfg(any(feature = "imap", feature = "jmap"))]
use io_pim::watch::PimWatchOptions;
#[cfg(birthday)]
use jiff::{Timestamp, tz::TimeZone};
#[cfg(any(firing, feature = "imap", feature = "jmap"))]
use log::warn;
use log::{debug, error, info};
use pimalaya_cli::{printer::Printer, signal::Shutdown};
use pimalaya_config::toml::TomlConfig;

#[cfg(birthday)]
use crate::config::BirthdayHook;
#[cfg(alarm)]
use crate::config::ItemHook;
#[cfg(api)]
use crate::config::api::ApiWatchConfig;
#[cfg(feature = "gcal")]
use crate::gcal;
#[cfg(feature = "gmail")]
use crate::gmail;
#[cfg(feature = "gpeople")]
use crate::gpeople;
#[cfg(feature = "msgraph")]
use crate::msgraph;
#[cfg(feature = "pimdir")]
use crate::pimdir;
use crate::{
    backend::Backend,
    config::{AccountConfig, Config},
    error::{self, ErrorCode},
    event::{ItemSummary, WatchEvent},
    hook::command::HookCommands,
    poll,
    stream::{WatchEvents, WatchMethod, WatchOutput, WatchStop},
};
#[cfg(dav)]
use crate::{
    config::dav::DavWatchConfig,
    dav::{self, DavKind, DavTarget},
};
#[cfg(feature = "imap")]
use crate::{
    config::imap::ImapWatchConfig,
    imap::{self, ImapWatchReport, Resolver},
};
#[cfg(feature = "jmap")]
use crate::{
    config::jmap::JmapConfig,
    event::WatchDomain,
    jmap::{self, JmapWatchReport},
};
#[cfg(feature = "maildir")]
use crate::{config::maildir::MaildirWatchConfig, maildir};
#[cfg(firing)]
use crate::{
    firing::{self, Firing, FiringBook, FiringShared},
    hook::{self, HookCollection},
};

/// Reconnect backoff floor.
const INITIAL_BACKOFF: Duration = Duration::from_secs(2);
/// Reconnect backoff ceiling.
const MAX_BACKOFF: Duration = Duration::from_secs(300);
/// A session that lived at least this long resets the backoff.
const HEALTHY_THRESHOLD: Duration = Duration::from_secs(60);
/// How often the command reads the signal while no event comes.
const SIGNAL_STEP: Duration = Duration::from_millis(100);
/// How long the hook commands still running at a shutdown are given to end
/// once sent SIGTERM.
const HOOK_GRACE: Duration = Duration::from_secs(1);

/// Watch accounts and fire their hooks on every change.
///
/// What each account watches is its own collection, so there is no
/// flag to override it: watching something else is another account.
#[derive(Debug, Parser)]
pub struct WatchCommand;

impl WatchCommand {
    /// Spawns one thread per selected account, prints what they observe,
    /// and once a termination signal asks, stops them and prints why.
    pub fn execute(
        self,
        printer: &mut impl Printer,
        config_paths: &[PathBuf],
        account_name: Option<&str>,
        backend: Backend,
    ) -> Result<()> {
        let mut config = Config::load(config_paths)?;
        let selected = select_accounts(&mut config, account_name)?;

        let signal = Shutdown::install()?;
        let shutdown = Arc::new(AtomicBool::new(false));
        #[cfg(firing)]
        let wakers = FiringWakers::default();
        let commands = HookCommands::start()?;
        let (sender, receiver) = mpsc::channel();
        let mut handles = Vec::with_capacity(selected.len());

        for (name, account) in selected {
            let shutdown = shutdown.clone();
            let events = WatchEvents::new(name.clone(), sender.clone(), commands.clone());
            #[cfg(firing)]
            let wakers = wakers.clone();

            let handle = thread::Builder::new().name(name.clone()).spawn(move || {
                watch_account(
                    &name,
                    account,
                    backend,
                    shutdown,
                    &events,
                    #[cfg(firing)]
                    wakers,
                )
            })?;

            handles.push(handle);
        }

        // NOTE: the threads hold the only senders left, so the channel
        // closes once every one of them ended.
        drop(sender);
        info!("press Ctrl+C to exit");

        let mut printed = Ok(());
        let mut stopping = false;

        loop {
            match receiver.recv_timeout(SIGNAL_STEP) {
                Ok(event) if printed.is_ok() => printed = printer.event(event),
                Ok(_) | Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => break,
            }

            // NOTE: a stdout no one reads any more stops the watch as a
            // signal does, and its failure is the command's.
            if !stopping && (signal.is_requested() || printed.is_err()) {
                stopping = true;
                info!("shutting down the watcher");
                poll::stop(&shutdown);

                // NOTE: rung after the flag is set, so a woken alarm
                // thread reads it and stops.
                #[cfg(firing)]
                for waker in wakers.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                    if let Err(err) = waker.wake() {
                        warn!("cannot wake a firing thread: {err}");
                    }
                }

                commands.stop(HOOK_GRACE);
            }
        }

        let mut stopped = Vec::new();

        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => (),
                Ok(Err(err)) => stopped.push(err),
                Err(_) => error!("an account thread panicked"),
            }
        }

        printed?;

        // NOTE: every account stopped on its own, a backend the build
        // leaves out, so nothing is left to watch.
        if !stopping {
            match stopped.into_iter().next() {
                Some(err) => return Err(err),
                None => bail!("Every account thread ended before a shutdown was requested"),
            }
        }

        printer.out(WatchOutput {
            stopped_by: WatchStop::Signal,
        })
    }
}

/// The accounts to watch: the one named, or every configured one.
fn select_accounts(
    config: &mut Config,
    account_name: Option<&str>,
) -> Result<Vec<(String, AccountConfig)>> {
    if account_name.is_some() {
        return Ok(vec![config.take_account(account_name)?]);
    }

    if config.accounts.is_empty() {
        bail!("No accounts configured");
    }

    let mut all: Vec<_> = config.accounts.drain().collect();
    all.sort_by(|(left, _), (right, _)| left.cmp(right));

    Ok(all)
}

/// Watches one account until `shutdown` is set, reopening the watch
/// with a capped backoff whenever a session ends.
///
/// A backend the build leaves out stops the account for the run, its
/// failure handed back: no reopening can build it.
fn watch_account(
    account: &str,
    config: AccountConfig,
    backend: Backend,
    shutdown: Arc<AtomicBool>,
    events: &WatchEvents,
    #[cfg(firing)] wakers: FiringWakers,
) -> Result<()> {
    let mut stopped = Ok(());
    let mut backoff = INITIAL_BACKOFF;
    #[cfg(firing)]
    let mut firings = FiringRunner::new(wakers);
    #[cfg(any(feature = "imap", feature = "gmail"))]
    let mut resume = Resume::default();

    while !shutdown.load(Ordering::SeqCst) {
        let started = Instant::now();

        let outcome = watch_session(
            account,
            &config,
            backend,
            &shutdown,
            events,
            #[cfg(firing)]
            &mut firings,
            #[cfg(any(feature = "imap", feature = "gmail"))]
            &mut resume,
        );

        // NOTE: neither an asked-for ending nor a failure raced on the
        // way out is news, and nothing is reopened either way.
        if shutdown.load(Ordering::SeqCst) {
            if let Err(err) = outcome {
                debug!("[{account}] session ended while shutting down: {err:#}");
            }

            break;
        }

        // NOTE: the event carries the code, which tells a refused account
        // from a network blip.
        match outcome {
            Ok(()) => debug!("[{account}] session ended, reopening"),
            Err(err) => {
                events.lost(&err);

                if matches!(
                    error::code(&err),
                    Some(ErrorCode::BackendNotBuilt | ErrorCode::CapabilityMissing)
                ) {
                    stopped = Err(err);
                    break;
                }
            }
        }

        // NOTE: a session that stayed up is evidence the server is
        // healthy, so the next failure starts from the floor rather than
        // inheriting an old outage's backoff.
        if started.elapsed() >= HEALTHY_THRESHOLD {
            backoff = INITIAL_BACKOFF;
        }

        if !sleep_backoff(&mut backoff, &shutdown) {
            break;
        }
    }

    #[cfg(firing)]
    firings.join(account);

    stopped
}

/// Runs one session against the account's active backend, with the method
/// that backend was asked for.
///
/// Which methods exist and which events have hooks are both declared in
/// the backend's own config, so anything it cannot do was already refused
/// when the file was read.
fn watch_session(
    #[cfg_attr(not(any(backend, feature = "pimdir")), allow(unused_variables))] account: &str,
    config: &AccountConfig,
    backend: Backend,
    shutdown: &Arc<AtomicBool>,
    events: &WatchEvents,
    #[cfg(firing)] firings: &mut FiringRunner,
    #[cfg(any(feature = "imap", feature = "gmail"))] resume: &mut Resume,
) -> Result<()> {
    #[cfg(feature = "imap")]
    if backend.allows_imap() {
        if let Some(imap_config) = &config.imap {
            let collection = imap_config.collection();
            let mut resolver = Resolver::new(imap_config, collection.value, shutdown);
            let on_event = |event: WatchEvent, summary: Option<ItemSummary>| {
                let hook = imap_config.hooks.get(&event);

                // NOTE: an IMAP delta names a UID and nothing else, so
                // what the hook wants is read on a second connection.
                let summary = match hook {
                    Some(_) => summary
                        .or_else(|| resolve_added(account, &event, |id| resolver.summary(id))),
                    None => None,
                };
                events.react(hook, &event, imap_config.collection(), summary.as_ref());
            };

            let (method, poll) = match &imap_config.watch {
                Some(ImapWatchConfig::Poll(poll)) => (
                    WatchMethod::Poll,
                    Some(imap::poll_interval(poll.interval())),
                ),
                _ => (WatchMethod::Idle, None),
            };

            let report = ImapWatchReport {
                on_open: || events.opened("imap", method, vec![collection]),
                on_lost: |err: Error| events.lost(&err),
                on_event,
            };

            return imap::watch(
                imap_config,
                collection.value,
                poll,
                &mut resume.imap,
                shutdown,
                watch_options(),
                report,
            );
        }

        if backend == Backend::Imap {
            return Err(error::backend_missing(account, "imap"));
        }
    }

    #[cfg(not(feature = "imap"))]
    if backend.allows_imap() && config.imap.is_some() {
        return Err(error::backend_not_built("imap"));
    }

    #[cfg(feature = "jmap")]
    if backend.allows_jmap() {
        if let Some(jmap_config) = &config.jmap {
            return watch_jmap(account, jmap_config, shutdown, events);
        }

        if backend == Backend::Jmap {
            return Err(error::backend_missing(account, "jmap"));
        }
    }

    #[cfg(not(feature = "jmap"))]
    if backend.allows_jmap() && config.jmap.is_some() {
        return Err(error::backend_not_built("jmap"));
    }

    #[cfg(feature = "maildir")]
    if backend.allows_maildir() {
        if let Some(maildir_config) = &config.maildir {
            let collection = maildir_config.collection();
            let MaildirWatchConfig::Poll(poll) = maildir_config
                .watch
                .clone()
                .unwrap_or(MaildirWatchConfig::Poll(Default::default()));

            let mut on_event = |event: WatchEvent, _summary: Option<ItemSummary>| {
                let hook = maildir_config.hooks.get(&event);
                events.react(hook, &event, maildir_config.collection(), None);
            };
            return maildir::watch(
                maildir_config,
                collection.value,
                poll.interval(),
                shutdown,
                || events.opened("maildir", WatchMethod::Poll, vec![collection]),
                &mut on_event,
            );
        }

        if backend == Backend::Maildir {
            return Err(error::backend_missing(account, "maildir"));
        }
    }

    #[cfg(not(feature = "maildir"))]
    if backend.allows_maildir() && config.maildir.is_some() {
        return Err(error::backend_not_built("maildir"));
    }

    #[cfg(feature = "caldav")]
    if backend.allows_caldav() {
        if let Some(caldav_config) = &config.caldav {
            let collection = caldav_config.collection();
            let mut on_event = |event: WatchEvent, _summary: Option<ItemSummary>| {
                let hook = caldav_config.hooks.get(&event);
                events.react(hook, &event, caldav_config.collection(), None);
            };
            let shared = match &caldav_config.hooks.on_alarm_trigger {
                Some(hook) => {
                    let hooks = FiringHooks::alarm(hook, collection);
                    Some(firings.ensure(account, hooks, shutdown, events)?)
                }
                None => None,
            };
            return dav::watch(
                caldav_config.server(),
                DavTarget {
                    collection: collection.value,
                    kind: DavKind::Calendar(caldav_config.hooks.domains()),
                    firings: shared,
                },
                dav_interval(&caldav_config.watch),
                shutdown,
                || events.opened("caldav", WatchMethod::Poll, vec![collection]),
                &mut on_event,
            );
        }

        if backend == Backend::Caldav {
            return Err(error::backend_missing(account, "caldav"));
        }
    }

    #[cfg(not(feature = "caldav"))]
    if backend.allows_caldav() && config.caldav.is_some() {
        return Err(error::backend_not_built("caldav"));
    }

    #[cfg(feature = "carddav")]
    if backend.allows_carddav() {
        if let Some(carddav_config) = &config.carddav {
            let collection = carddav_config.collection();
            let mut on_event = |event: WatchEvent, _summary: Option<ItemSummary>| {
                let hook = carddav_config.hooks.get(&event);
                events.react(hook, &event, carddav_config.collection(), None);
            };
            let shared = match &carddav_config.hooks.on_birthday_trigger {
                Some(hook) => {
                    let hooks = FiringHooks::birthday(hook, collection);
                    Some(firings.ensure(account, hooks, shutdown, events)?)
                }
                None => None,
            };
            return dav::watch(
                carddav_config.server(),
                DavTarget {
                    collection: collection.value,
                    kind: DavKind::Addressbook,
                    firings: shared,
                },
                dav_interval(&carddav_config.watch),
                shutdown,
                || events.opened("carddav", WatchMethod::Poll, vec![collection]),
                &mut on_event,
            );
        }

        if backend == Backend::Carddav {
            return Err(error::backend_missing(account, "carddav"));
        }
    }

    #[cfg(not(feature = "carddav"))]
    if backend.allows_carddav() && config.carddav.is_some() {
        return Err(error::backend_not_built("carddav"));
    }

    #[cfg(feature = "msgraph")]
    if backend.allows_msgraph() {
        if let Some(msgraph_config) = &config.msgraph {
            let collections: Vec<_> = msgraph_config
                .collections()
                .into_iter()
                .map(|(_, collection)| collection)
                .collect();
            let resolve = msgraph_config.hooks.on_message_add.is_some();

            // NOTE: one Graph account watches up to three domains, so the
            // collection a hook templates against follows the event.
            let mut on_event = |event: WatchEvent, summary: Option<ItemSummary>| {
                if let Some(collection) = msgraph_config.collection(event.domain()) {
                    let hook = msgraph_config.hooks.get(&event);
                    events.react(hook, &event, collection, summary.as_ref());
                }
            };

            return msgraph::watch(
                msgraph_config,
                ApiWatchConfig::interval(&msgraph_config.watch),
                resolve,
                shutdown,
                || events.opened("msgraph", WatchMethod::Poll, collections),
                &mut on_event,
            );
        }

        if backend == Backend::Msgraph {
            return Err(error::backend_missing(account, "msgraph"));
        }
    }

    #[cfg(not(feature = "msgraph"))]
    if backend.allows_msgraph() && config.msgraph.is_some() {
        return Err(error::backend_not_built("msgraph"));
    }

    #[cfg(feature = "gmail")]
    if backend.allows_gmail() {
        if let Some(gmail_config) = &config.gmail {
            let collection = gmail_config.collection();
            let resolve = gmail_config.hooks.on_message_add.is_some();
            let mut on_event = |event: WatchEvent, summary: Option<ItemSummary>| {
                let hook = gmail_config.hooks.get(&event);
                events.react(hook, &event, gmail_config.collection(), summary.as_ref());
            };

            return gmail::watch(
                gmail_config,
                ApiWatchConfig::interval(&gmail_config.watch),
                resolve,
                &mut resume.gmail,
                shutdown,
                || events.opened("gmail", WatchMethod::Poll, vec![collection]),
                &mut on_event,
            );
        }

        if backend == Backend::Gmail {
            return Err(error::backend_missing(account, "gmail"));
        }
    }

    #[cfg(not(feature = "gmail"))]
    if backend.allows_gmail() && config.gmail.is_some() {
        return Err(error::backend_not_built("gmail"));
    }

    #[cfg(feature = "gcal")]
    if backend.allows_gcal() {
        if let Some(gcal_config) = &config.gcal {
            let collection = gcal_config.collection();
            let mut on_event = |event: WatchEvent, _summary: Option<ItemSummary>| {
                let hook = gcal_config.hooks.get(&event);
                events.react(hook, &event, gcal_config.collection(), None);
            };

            return gcal::watch(
                gcal_config,
                ApiWatchConfig::interval(&gcal_config.watch),
                shutdown,
                || events.opened("gcal", WatchMethod::Poll, vec![collection]),
                &mut on_event,
            );
        }

        if backend == Backend::Gcal {
            return Err(error::backend_missing(account, "gcal"));
        }
    }

    #[cfg(not(feature = "gcal"))]
    if backend.allows_gcal() && config.gcal.is_some() {
        return Err(error::backend_not_built("gcal"));
    }

    #[cfg(feature = "gpeople")]
    if backend.allows_gpeople() {
        if let Some(gpeople_config) = &config.gpeople {
            let collection = gpeople_config.collection();
            let mut on_event = |event: WatchEvent, _summary: Option<ItemSummary>| {
                let hook = gpeople_config.hooks.get(&event);
                events.react(hook, &event, gpeople_config.collection(), None);
            };

            return gpeople::watch(
                gpeople_config,
                ApiWatchConfig::interval(&gpeople_config.watch),
                shutdown,
                || events.opened("gpeople", WatchMethod::Poll, vec![collection]),
                &mut on_event,
            );
        }

        if backend == Backend::Gpeople {
            return Err(error::backend_missing(account, "gpeople"));
        }
    }

    #[cfg(not(feature = "gpeople"))]
    if backend.allows_gpeople() && config.gpeople.is_some() {
        return Err(error::backend_not_built("gpeople"));
    }

    #[cfg(feature = "pimdir")]
    if backend.allows_pimdir() {
        if let Some(pimdir_config) = &config.pimdir {
            let hooks = &pimdir_config.hooks;
            let hooks = FiringHooks {
                alarm: hooks
                    .on_alarm_trigger
                    .as_ref()
                    .zip(pimdir_config.calendar()),
                birthday: hooks
                    .on_birthday_trigger
                    .as_ref()
                    .zip(pimdir_config.addressbook()),
            };

            if hooks.alarm.is_none() && hooks.birthday.is_none() {
                bail!("Account has no `pimdir` hook with its collection, so nothing to watch for");
            }

            let shared = firings.ensure(account, hooks, shutdown, events)?;
            let collections = pimdir_config.collections();
            let on_open = || events.opened("pimdir", WatchMethod::Poll, collections);
            return pimdir::watch(pimdir_config, shutdown, shared, on_open);
        }

        if backend == Backend::Pimdir {
            return Err(error::backend_missing(account, "pimdir"));
        }
    }

    #[cfg(not(feature = "pimdir"))]
    if backend.allows_pimdir() && config.pimdir.is_some() {
        return Err(error::backend_not_built("pimdir"));
    }

    bail!(
        "Account has no usable backend block (expected one of `imap`, `jmap`, `maildir`, \
         `caldav`, `carddav`, `msgraph`, `gmail`, `gcal`, `gpeople`, `pimdir`); use \
         `-b/--backend` to pin a specific one"
    )
}

/// What a session leaves for the next one of its account to resume
/// from, so a lost connection hides nothing that moved meanwhile.
#[cfg(any(feature = "imap", feature = "gmail"))]
#[derive(Default)]
struct Resume {
    /// What the IMAP watch knew of its mailbox.
    #[cfg(feature = "imap")]
    imap: Option<ImapMailboxWatchState>,
    /// How far the Gmail history was read.
    #[cfg(feature = "gmail")]
    gmail: Option<String>,
}

/// The thread firing an account's alarms and dates, beside its watch.
///
/// It lives as long as the account, not the session: a session lost to
/// a dropped connection leaves the firings it read firing on time while
/// the next one connects, and that one replaces them with what it reads.
#[cfg(firing)]
struct FiringRunner {
    /// Where the thread's waker is left for a shutdown to ring.
    wakers: FiringWakers,
    started: Option<(Arc<FiringShared>, thread::JoinHandle<()>)>,
}

/// The waker of every firing thread, which a shutdown rings once its flag
/// is set: a thread blocks until its next firing, which may be hours
/// away, and would otherwise not notice.
#[cfg(firing)]
type FiringWakers = Arc<Mutex<Vec<CeichasWaker>>>;

/// The hooks a firing thread fires, each with the collection it is
/// about.
#[cfg(firing)]
struct FiringHooks<'a> {
    /// `on-alarm-trigger`, for the alarms of a calendar.
    #[cfg(alarm)]
    alarm: Option<(&'a ItemHook, HookCollection<'a>)>,
    /// `on-birthday-trigger`, for the dates of an addressbook.
    #[cfg(birthday)]
    birthday: Option<(&'a BirthdayHook, HookCollection<'a>)>,
}

#[cfg(firing)]
impl<'a> FiringHooks<'a> {
    /// The alarm hook alone.
    #[cfg(feature = "caldav")]
    fn alarm(hook: &'a ItemHook, collection: HookCollection<'a>) -> Self {
        Self {
            alarm: Some((hook, collection)),
            #[cfg(birthday)]
            birthday: None,
        }
    }

    /// The birthday hook alone.
    #[cfg(feature = "carddav")]
    fn birthday(hook: &'a BirthdayHook, collection: HookCollection<'a>) -> Self {
        Self {
            #[cfg(alarm)]
            alarm: None,
            birthday: Some((hook, collection)),
        }
    }
}

#[cfg(firing)]
impl FiringRunner {
    /// No thread yet, its waker to be left in `wakers`.
    fn new(wakers: FiringWakers) -> Self {
        Self {
            wakers,
            started: None,
        }
    }

    /// The firings of this account, starting its thread on the first
    /// session to fire `hooks`, each firing reported to `events`.
    fn ensure(
        &mut self,
        account: &str,
        hooks: FiringHooks<'_>,
        shutdown: &Arc<AtomicBool>,
        events: &WatchEvents,
    ) -> Result<&FiringShared> {
        if let Some(started) = self.started.take() {
            let (shared, _) = self.started.insert(started);
            return Ok(shared);
        }

        let timer = CeichasTimer::new(Default::default())?;
        debug!("[{account}] firings wait on {:?}", timer.backend());

        // NOTE: left before the thread first reads the flag, so a
        // shutdown racing the start either stops it before its first
        // wait or rings this waker.
        self.wakers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(timer.waker());

        let book = FiringBook::new();
        #[cfg(birthday)]
        let book = FiringBook {
            rule: hooks.birthday.map(|(hook, _)| hook.rule()),
            ..book
        };

        #[cfg(alarm)]
        let alarm = hooks
            .alarm
            .map(|(hook, collection)| (hook.clone(), collection.name, collection.value.to_owned()));
        #[cfg(birthday)]
        let birthday = hooks
            .birthday
            .map(|(hook, collection)| (hook.clone(), collection.name, collection.value.to_owned()));

        let shared = Arc::new(FiringShared::new(timer.waker(), book));
        let thread_shared = shared.clone();
        let thread_shutdown = shutdown.clone();
        let events = events.clone();

        let handle = thread::Builder::new()
            .name(format!("{account}-firings"))
            .spawn(move || {
                firing::run(
                    &thread_shared,
                    timer,
                    &thread_shutdown,
                    |firing| match firing {
                        #[cfg(alarm)]
                        Firing::Alarm(firing) => {
                            let Some((hook, name, value)) = &alarm else {
                                return;
                            };
                            let collection = HookCollection { name, value };
                            let fired = hook::run_alarm(hook, collection, firing);
                            events.alarm(collection, firing, fired);
                        }
                        #[cfg(birthday)]
                        Firing::Birthday(firing) => {
                            let Some((hook, name, value)) = &birthday else {
                                return;
                            };
                            let collection = HookCollection { name, value };
                            let today = Timestamp::now()
                                .to_zoned_datetime(TimeZone::system())
                                .date();
                            let fired = hook::run_birthday(hook, collection, firing, today);
                            events.birthday(collection, firing, today, fired);
                        }
                    },
                )
            })?;

        let (shared, _) = self.started.insert((shared, handle));
        Ok(shared)
    }

    /// Waits for the thread, which ends once a shutdown is requested.
    fn join(self, account: &str) {
        if let Some((_, handle)) = self.started
            && handle.join().is_err()
        {
            warn!("[{account}] firing thread panicked");
        }
    }
}

/// The poll interval a DAV backend was configured with, WebDAV having
/// the one method whatever domain it holds.
#[cfg(dav)]
fn dav_interval(watch: &Option<DavWatchConfig>) -> Option<Duration> {
    let DavWatchConfig::Poll(poll) = watch
        .clone()
        .unwrap_or(DavWatchConfig::Poll(Default::default()));

    poll.interval()
}

/// Watches the domains a `jmap` block configures, on one session, until
/// `shutdown` is set.
///
/// A change names an id and nothing else, so the envelope a mail hook
/// wants is read on a second session.
#[cfg(feature = "jmap")]
fn watch_jmap(
    account: &str,
    config: &JmapConfig,
    shutdown: &Arc<AtomicBool>,
    events: &WatchEvents,
) -> Result<()> {
    let method = match jmap::poll_interval(config) {
        Some(_) => WatchMethod::Poll,
        None => WatchMethod::Push,
    };

    let mut resolver = jmap::Resolver::new(config, shutdown);
    let on_event = |event: WatchEvent, summary: Option<ItemSummary>| {
        let Some(collection) = config.collection(event.domain()) else {
            return;
        };
        let hook = config.hooks.get(&event);
        let summary = match hook {
            Some(_) if event.domain() == WatchDomain::Message => {
                summary.or_else(|| resolve_added(account, &event, |id| resolver.summary(id)))
            }
            _ => None,
        };
        events.react(hook, &event, collection, summary.as_ref());
    };

    let report = JmapWatchReport {
        on_open: || {
            let collections = config.collections().into_iter();
            let collections = collections.map(|(_, collection)| collection);
            events.opened("jmap", method, collections.collect());
        },
        on_lost: |err: Error| events.lost(&err),
        on_event,
    };

    jmap::watch(config, shutdown, watch_options(), report)
}

/// The backoff of io-pim's watch: carillon's, the one every other
/// backend's session loop takes.
#[cfg(any(feature = "imap", feature = "jmap"))]
fn watch_options() -> PimWatchOptions {
    PimWatchOptions {
        floor: INITIAL_BACKOFF,
        ceiling: MAX_BACKOFF,
        healthy: HEALTHY_THRESHOLD,
    }
}

/// Resolves an arrival through `summary`, the caller having already found
/// the hook that will consume one. Anything else costs nothing.
#[cfg(any(feature = "imap", feature = "jmap"))]
fn resolve_added(
    account: &str,
    event: &WatchEvent,
    summary: impl FnOnce(&str) -> Result<ItemSummary>,
) -> Option<ItemSummary> {
    let WatchEvent::ItemAdded { id, .. } = event else {
        return None;
    };

    match summary(id) {
        Ok(summary) => Some(summary),
        Err(err) => {
            warn!("[{account}] cannot resolve item `{id}`: {err:#}");
            None
        }
    }
}

/// Sleeps the current backoff, then doubles it toward the ceiling.
///
/// The sleep is [`poll::sleep`], which a shutdown ends: it returns false
/// as soon as one is requested.
fn sleep_backoff(backoff: &mut Duration, shutdown: &Arc<AtomicBool>) -> bool {
    if !poll::sleep(*backoff, shutdown) {
        return false;
    }

    *backoff = (*backoff * 2).min(MAX_BACKOFF);

    true
}
