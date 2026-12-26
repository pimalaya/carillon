//! # Endpoint
//!
//! An io-pim endpoint resolving its secret again at each opening
//! ([`FreshEndpoint`]): carillon's rule for a watch, whose sessions
//! reopen for as long as it runs, so a credential command printing a
//! token is run again for each session rather than once for the watch.
//! A backend opening a session of its own per connection resolves the
//! secret itself and hands it to its endpoint raw ([`resolved`]). The
//! envelope resolvers of IMAP and JMAP hold such a session, opened again
//! once when a read fails on it ([`retried_once`]).

#[cfg(any(feature = "imap", feature = "jmap"))]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(feature = "imap", feature = "jmap"))]
use io_free::io::Io;
use io_free::run::Run;
use io_pim::endpoint::{PimEndpointSessionLocal, PimMemo};
#[cfg(any(feature = "jmap", dav, api))]
use io_pim::{endpoint::PimEndpoint, session::PimBackend};
#[cfg(any(feature = "imap", feature = "jmap"))]
use io_pim::{
    endpoint::PimEndpointWatchLocal,
    error::Result,
    watch::{PimWatchEnd, PimWatchParams},
};
#[cfg(any(feature = "imap", feature = "jmap"))]
use log::debug;
use pimalaya_config::secret::{Secret, SecretResolver};

use crate::app::boot;
#[cfg(any(feature = "jmap", dav, api))]
use crate::{
    app::{App, net::labelled},
    error,
};

/// An endpoint forgetting every secret of the memo it is lent before it
/// opens a session, the rest delegated to the endpoint it wraps.
#[cfg(any(feature = "imap", feature = "jmap"))]
pub struct FreshEndpoint<E>(pub E);

#[cfg(any(feature = "imap", feature = "jmap"))]
impl<V, E: PimEndpointSessionLocal<V>> PimEndpointSessionLocal<V> for FreshEndpoint<E> {
    async fn open(&mut self, io: Io<V>, memo: &mut PimMemo) -> Result<()> {
        memo.clear();
        PimEndpointSessionLocal::open(&mut self.0, io, memo).await
    }

    async fn close(&mut self, io: Io<V>) -> Result<()> {
        PimEndpointSessionLocal::close(&mut self.0, io).await
    }

    async fn keep(&mut self, io: Io<V>) -> Result<()> {
        PimEndpointSessionLocal::keep(&mut self.0, io).await
    }
}

#[cfg(any(feature = "imap", feature = "jmap"))]
impl<V, E: PimEndpointWatchLocal<V>> PimEndpointWatchLocal<V> for FreshEndpoint<E> {
    type Cursor = E::Cursor;

    async fn watch(
        &mut self,
        io: Io<V>,
        memo: &mut PimMemo,
        params: &PimWatchParams<'_>,
        cursor: &mut Option<Self::Cursor>,
    ) -> Result<PimWatchEnd> {
        PimEndpointWatchLocal::watch(&mut self.0, io, memo, params, cursor).await
    }
}

/// The app of one connection beside the endpoint keeping its session,
/// which the library's commands are lent.
///
/// A host is built per connection, and a fresh one replaces it with a
/// fresh credential and proxy password, its app closing the old
/// connections as it drops.
#[cfg(any(feature = "jmap", dav, api))]
pub struct EndpointHost<C: PimBackend> {
    /// The app the commands run on.
    pub app: App<'static>,
    /// The endpoint, its session open.
    pub endpoint: PimEndpoint<C>,
}

#[cfg(any(feature = "jmap", dav, api))]
impl<C: PimBackend> EndpointHost<C> {
    /// Opens the session of `endpoint` on `app`, the server's silence
    /// named above its failure when a read timed out on it.
    pub fn open(mut app: App<'static>, mut endpoint: PimEndpoint<C>) -> anyhow::Result<Self>
    where
        PimEndpoint<C>: PimEndpointSessionLocal<<App<'static> as Run>::Vocab>,
    {
        app.modules.net.forget_silence();
        let memo = &mut PimMemo::new();
        let opened = app.run(|io| PimEndpointSessionLocal::open(&mut endpoint, io, memo));
        let silent = app.modules.net.silent();
        opened.map_err(|err| labelled(error::pim(err), silent))?;

        Ok(Self { app, endpoint })
    }

    /// Runs `run` on the app and the session.
    pub fn with<T>(&mut self, run: impl FnOnce(&mut App<'static>, &mut C::Session) -> T) -> T {
        let session = self.endpoint.session_mut();
        let session = session.expect("a host keeps its endpoint open");
        run(&mut self.app, session)
    }

    /// Forgets the silence an earlier request failed on, before the
    /// requests whose failure [`Self::silenced`] labels.
    pub fn forget_silence(&mut self) {
        self.app.modules.net.forget_silence();
    }

    /// `err`, the server's silence named above it when a read of the app
    /// timed out on it.
    pub fn silenced(&self, err: anyhow::Error) -> anyhow::Error {
        labelled(err, self.app.modules.net.silent())
    }
}

/// `secret` resolved through `resolver` and handed back raw, so that the
/// endpoint opening with it runs no command, and a resolver lent to
/// several backends runs each distinct command once.
pub fn resolved(
    secret: Option<Secret>,
    resolver: &mut SecretResolver,
) -> anyhow::Result<Option<Secret>> {
    let Some(secret) = secret else {
        return Ok(None);
    };

    let resolved = boot().run(|io| resolver.resolve(io, &secret))?;
    Ok(Some(Secret::Raw(resolved)))
}

/// Runs `fetch` on the held session, opened by `open` when there is none,
/// and once more on a fresh one when it fails, unless `shutdown` was
/// requested meanwhile; a session a fetch failed on is dropped.
#[cfg(any(feature = "imap", feature = "jmap"))]
pub fn retried_once<C, T>(
    host: &mut Option<C>,
    shutdown: &AtomicBool,
    mut open: impl FnMut() -> anyhow::Result<C>,
    mut fetch: impl FnMut(&mut C) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let mut attempt = |host: &mut Option<C>| {
        let held = match host {
            Some(held) => held,
            None => host.insert(open()?),
        };

        fetch(held)
    };

    let fetched = match attempt(host) {
        Ok(fetched) => return Ok(fetched),
        Err(err) if shutdown.load(Ordering::SeqCst) => Err(err),
        Err(err) => {
            debug!("resolver session lost, reconnecting: {err:#}");
            *host = None;
            attempt(host)
        }
    };

    if fetched.is_err() {
        *host = None;
    }

    fetched
}

#[cfg(all(test, any(feature = "imap", feature = "jmap")))]
mod tests {
    use std::{cell::Cell, sync::atomic::AtomicBool};

    use anyhow::{Result, anyhow};

    use crate::endpoint::*;

    /// A fetch failing on the held session is run once more on a fresh
    /// one, which the resolver keeps once it went through.
    #[test]
    fn a_failed_fetch_is_retried_once_on_a_fresh_session() {
        let shutdown = AtomicBool::new(false);
        let opened = Cell::new(0);
        let mut host = Some(0);

        let open = || {
            opened.set(opened.get() + 1);
            Ok(opened.get())
        };
        let fetch = |held: &mut u32| match *held {
            0 => Err(anyhow!("connection closed")),
            held => Ok(held),
        };

        assert_eq!(1, retried_once(&mut host, &shutdown, open, fetch).unwrap());
        assert_eq!(1, opened.get());
        assert_eq!(Some(1), host);
    }

    /// A fetch failing on both sessions drops the last one, so the next
    /// resolve opens a fresh session, each opening its own connection.
    #[test]
    fn a_failed_resolve_drops_its_session() {
        let shutdown = AtomicBool::new(false);
        let opened = Cell::new(0);
        let mut host = None;

        let open = || {
            opened.set(opened.get() + 1);
            Ok(opened.get())
        };
        let fetch = |_: &mut u32| -> Result<()> { Err(anyhow!("refused")) };

        assert!(retried_once(&mut host, &shutdown, open, fetch).is_err());
        assert_eq!(2, opened.get());
        assert_eq!(None, host);
    }

    /// A session held from an earlier resolve is used again, nothing
    /// opened.
    #[test]
    fn a_held_session_is_used_again() {
        let shutdown = AtomicBool::new(false);
        let mut host = Some(7);
        let open = || -> Result<u32> { panic!("opened") };

        let fetched = retried_once(&mut host, &shutdown, open, |held| Ok(*held));
        assert_eq!(7, fetched.unwrap());
        assert_eq!(Some(7), host);
    }

    /// A fetch failing once a shutdown was requested is not run again,
    /// and its session is dropped.
    #[test]
    fn a_fetch_failing_after_a_shutdown_is_not_retried() {
        let shutdown = AtomicBool::new(true);
        let opened = Cell::new(0);
        let mut host = None;

        let open = || {
            opened.set(opened.get() + 1);
            Ok(opened.get())
        };
        let fetch = |_: &mut u32| -> Result<()> { Err(anyhow!("interrupted")) };

        assert!(retried_once(&mut host, &shutdown, open, fetch).is_err());
        assert_eq!(1, opened.get());
        assert_eq!(None, host);
    }
}
