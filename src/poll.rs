//! # Poll
//!
//! The interruptible sleep every polled backend and the reconnect backoff
//! wait on, which a requested shutdown ends at once, and the retry of a
//! round on a fresh connection.

use std::{
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use log::debug;

/// Held to read a shutdown flag before waiting on [`RING`], and to ring
/// it, so a ring never falls between the read and the wait.
static RING_LOCK: Mutex<()> = Mutex::new(());

/// Rung by [`stop`], waking every sleep to read its shutdown flag again.
static RING: Condvar = Condvar::new();

/// Sleeps `total`, returning false as soon as a shutdown is requested
/// through [`stop`].
pub fn sleep(total: Duration, shutdown: &Arc<AtomicBool>) -> bool {
    let deadline = Instant::now() + total;
    let mut guard = RING_LOCK.lock().unwrap_or_else(PoisonError::into_inner);

    loop {
        if shutdown.load(Ordering::SeqCst) {
            return false;
        }

        let now = Instant::now();

        if now >= deadline {
            return true;
        }

        guard = RING
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// Requests a shutdown: sets `shutdown`, then wakes every sleep so the
/// ones reading it end.
pub fn stop(shutdown: &AtomicBool) {
    shutdown.store(true, Ordering::SeqCst);

    let _guard = RING_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    RING.notify_all();
}

/// Runs `round` on `client`, and once more on a fresh client from `open`
/// when it fails, unless a shutdown was requested meanwhile.
///
/// The connection sat idle since the last round, which a server is free
/// to close, and its credential may have expired, so a failed round is
/// given a fresh connection and a fresh credential before the session is
/// given up.
#[cfg_attr(not(any(feature = "jmap", dav, api)), allow(dead_code))]
pub fn retried<C>(
    client: &mut C,
    shutdown: &AtomicBool,
    open: impl FnOnce() -> Result<C>,
    mut round: impl FnMut(&mut C) -> Result<()>,
) -> Result<()> {
    let Err(err) = round(client) else {
        return Ok(());
    };

    if shutdown.load(Ordering::SeqCst) {
        return Ok(());
    }

    debug!("round failed, reconnecting: {err:#}");
    *client = open()?;
    round(client)
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    use anyhow::{Result, anyhow};

    use crate::poll::{retried, sleep, stop};

    /// A round failing on the held client is run again on a fresh one,
    /// opened once, which the session keeps.
    #[test]
    fn a_failed_round_is_run_again_on_a_fresh_client() {
        let shutdown = AtomicBool::new(false);
        let opened = Cell::new(0);
        let mut client = 1;

        let open = || {
            opened.set(opened.get() + 1);
            Ok(2)
        };
        let round = |client: &mut u32| match *client {
            1 => Err(anyhow!("connection closed")),
            _ => Ok(()),
        };

        retried(&mut client, &shutdown, open, round).unwrap();
        assert_eq!(1, opened.get());
        assert_eq!(2, client);
    }

    /// A round that went through opens nothing.
    #[test]
    fn a_round_that_went_through_opens_nothing() {
        let shutdown = AtomicBool::new(false);
        let mut client = 1;
        let open = || -> Result<u32> { panic!("opened") };

        retried(&mut client, &shutdown, open, |_| Ok(())).unwrap();
        assert_eq!(1, client);
    }

    /// A round failing once a shutdown was requested is the shutdown: no
    /// fresh client, no failure.
    #[test]
    fn a_round_failing_after_a_shutdown_is_not_run_again() {
        let shutdown = AtomicBool::new(true);
        let mut client = 1;
        let open = || -> Result<u32> { panic!("opened") };
        let round = |_: &mut u32| Err(anyhow!("interrupted"));

        retried(&mut client, &shutdown, open, round).unwrap();
        assert_eq!(1, client);
    }

    /// A round failing on the fresh client too fails the session, and so
    /// does a fresh client that cannot open.
    #[test]
    fn a_round_failing_twice_fails() {
        let shutdown = AtomicBool::new(false);
        let mut client = 1;
        let round = |_: &mut u32| Err(anyhow!("refused"));

        let failed = retried(&mut client, &shutdown, || Ok(2), round);
        assert_eq!("refused", failed.unwrap_err().to_string());

        let unopened = || -> Result<u32> { Err(anyhow!("cannot connect")) };
        let failed = retried(&mut client, &shutdown, unopened, round);
        assert_eq!("cannot connect", failed.unwrap_err().to_string());
    }

    /// A sleep nothing stops runs its course.
    #[test]
    fn a_sleep_nothing_stops_runs_its_course() {
        let shutdown = Arc::new(AtomicBool::new(false));
        assert!(sleep(Duration::from_millis(10), &shutdown));
    }

    /// A sleep asked once a shutdown was requested ends at once, however
    /// long it was.
    #[test]
    fn a_sleep_after_a_stop_ends_at_once() {
        let shutdown = Arc::new(AtomicBool::new(false));
        stop(&shutdown);

        let started = Instant::now();
        assert!(!sleep(Duration::from_secs(60), &shutdown));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// A stop rung while a sleep waits wakes it, however long it was.
    #[test]
    fn a_stop_wakes_a_sleep_in_progress() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let stopper = shutdown.clone();

        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            stop(&stopper);
        });

        let started = Instant::now();
        assert!(!sleep(Duration::from_secs(60), &shutdown));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(shutdown.load(Ordering::SeqCst));
    }
}
