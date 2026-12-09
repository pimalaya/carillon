//! # App
//!
//! The catalogue carillon runs every coroutine on, declared with io-free's
//! `app!`: io-free-hosts' environment, file system and process modules,
//! which the configuration loader and the secret commands ask, the notify
//! module the hooks show their notifications through, and, in a build
//! with a network backend, carillon's own [`net`] module. IMAP adds the
//! [`time`] module its watch sleeps on, io-imap's tags and the [`watch`]
//! module its changes reach.
//!
//! An [`App`] is built from an [`AppView`]: one backend's TLS and proxy
//! tables as its network profile, the silence its reads wait at most and
//! the shutdown they look at. A session builds one per connection from
//! the view of its backend, its thread being its worker; [`boot`] builds
//! one from a default view, for what reaches no network (the loader, the
//! secret commands, the notifications, Maildir).
//!
//! With the `notify` cargo feature, `notify` names the libdbus module on
//! Linux and the BSDs, the notify-rust one on macOS and Windows (their own
//! notification centres); without it, the `unbuilt` one.

#[cfg(network)]
pub mod net;
#[cfg(feature = "imap")]
pub mod time;
#[cfg(not(feature = "notify"))]
pub mod unbuilt;
#[cfg(feature = "imap")]
pub mod watch;

#[cfg(network)]
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock, atomic::AtomicBool},
    time::Duration,
};

#[cfg(network)]
use anyhow::Result;
#[cfg(network)]
use io_free::{net::connect::NetProfile, run::Run};
#[cfg(network)]
use io_free_hosts::net::view::NetView;
#[cfg(all(
    feature = "notify",
    not(any(target_os = "macos", target_os = "windows"))
))]
use io_free_hosts::notify::dbus as notify;
#[cfg(all(feature = "notify", any(target_os = "macos", target_os = "windows")))]
use io_free_hosts::notify::rust as notify;
#[cfg(network)]
use pimalaya_config::{
    net::{ProxyConfig, TlsConfig, profile_view},
    secret::SecretResolver,
};

#[cfg(network)]
use crate::app::net::NET_TIMEOUT;
#[cfg(not(feature = "notify"))]
use crate::app::unbuilt as notify;

#[cfg(all(network, feature = "imap"))]
io_free::app! {
    net: crate::app::net;
    env: io_free_hosts::env::std;
    fs: io_free_hosts::fs::std;
    process: io_free_hosts::process::std;
    notify: crate::app::notify;
    time: crate::app::time;
    tag: io_imap::tag;
    watch: crate::app::watch;
}

#[cfg(all(network, not(feature = "imap")))]
io_free::app! {
    net: crate::app::net;
    env: io_free_hosts::env::std;
    fs: io_free_hosts::fs::std;
    process: io_free_hosts::process::std;
    notify: crate::app::notify;
}

#[cfg(not(network))]
io_free::app! {
    env: io_free_hosts::env::std;
    fs: io_free_hosts::fs::std;
    process: io_free_hosts::process::std;
    notify: crate::app::notify;
}

/// The view [`boot`] builds its apps from.
#[cfg(network)]
static BOOT: LazyLock<AppView> = LazyLock::new(AppView::default);

/// What an [`App`] is built from: the network settings of one backend,
/// how long its server may stay silent, and the shutdown its waits look
/// at.
#[cfg(network)]
#[derive(Debug)]
pub struct AppView {
    /// The backend's TLS and proxy as profile 0, a connect and a write
    /// bounded at [`NET_TIMEOUT`].
    pub net: NetView,
    /// How long a read asking no deadline waits at most, for ever when
    /// `None`.
    pub silence: Option<Duration>,
    /// Set once a shutdown is requested.
    pub shutdown: Arc<AtomicBool>,
}

#[cfg(network)]
impl AppView {
    /// The view of a backend reading `tls` and `proxy`, its proxy password
    /// resolved through `resolver`, its reads waiting `silence` at most and
    /// looking at `shutdown`.
    pub fn new(
        tls: &TlsConfig,
        proxy: Option<&ProxyConfig>,
        resolver: &mut SecretResolver,
        shutdown: &Arc<AtomicBool>,
        silence: Option<Duration>,
    ) -> Result<Self> {
        if let Some(password) = proxy.and_then(|proxy| proxy.password.as_ref()) {
            boot().run(|io| resolver.resolve(io, password))?;
        }

        let profile = profile_view(tls, proxy, resolver)?;

        Ok(Self {
            net: NetView {
                profiles: BTreeMap::from([(NetProfile::default(), profile)]),
                ..net_view()
            },
            silence,
            shutdown: shutdown.clone(),
        })
    }
}

#[cfg(network)]
impl Default for AppView {
    fn default() -> Self {
        Self {
            net: net_view(),
            silence: None,
            shutdown: Arc::default(),
        }
    }
}

#[cfg(network)]
impl AsRef<AppView> for AppView {
    fn as_ref(&self) -> &AppView {
        self
    }
}

impl<'a> App<'a> {
    /// Builds the modules from `view`, the terminal lent to a secret
    /// command so that it can prompt.
    #[cfg(network)]
    pub fn from_view(view: &'a AppView) -> Self {
        let mut app = Self::new(view);
        app.modules.process.terminal = true;
        app
    }
}

/// An app reaching no network, built from a default view, the terminal
/// lent to a secret command.
pub fn boot() -> App<'static> {
    #[cfg(network)]
    let app = App::from_view(&BOOT);

    #[cfg(not(network))]
    let app = {
        let mut app = App::new(&());
        app.modules.process.terminal = true;
        app
    };

    app
}

/// The default network settings: the system's proxy, a connect and a write
/// bounded at [`NET_TIMEOUT`], no read deadline, carillon's net module
/// slicing each read itself.
#[cfg(network)]
fn net_view() -> NetView {
    NetView {
        connect_timeout: Some(NET_TIMEOUT),
        write_timeout: Some(NET_TIMEOUT),
        ..NetView::default()
    }
}
