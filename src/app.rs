//! # App
//!
//! The catalogue carillon runs every coroutine on, declared with io-free's
//! `app!`: the std hosts of the environment, the file system and the
//! processes (io-env-std, io-fs-std, io-process-std), which the
//! configuration loader and the secret commands ask, the notify module the
//! hooks show their notifications through, and, in a build with a network
//! backend, carillon's own [`net`] module. The [`clock`] module answers
//! the clock, Maildir's file names and the waits of a watch, carillon's
//! own [`time`] module in a build with a network backend, which a
//! shutdown interrupts. IMAP adds io-random-std, which draws its command
//! tags and its SCRAM client nonce, and the [`events`] module takes what
//! a watch emits.
//!
//! An [`App`] is built from an [`AppView`]: one backend's TLS and proxy
//! tables as its network profile, the silence its reads wait at most and
//! the shutdown they look at. A session builds a view and its app per
//! connection, the proxy password resolved again with the credential,
//! its thread being its worker; [`boot`] builds one from a default view,
//! for what reaches no network (the loader, the secret commands, the
//! notifications, Maildir). The modules share the view, so an app
//! borrows none.
//!
//! With the `notify` cargo feature, `notify` names io-notify-dbus on
//! Linux and the BSDs, io-notify-rust on macOS and Windows (their own
//! notification centres); without it, the `unbuilt` one.

pub mod events;
#[cfg(network)]
pub mod net;
#[cfg(network)]
pub mod time;
#[cfg(not(feature = "notify"))]
pub mod unbuilt;

#[cfg(network)]
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock, atomic::AtomicBool},
    time::Duration,
};

#[cfg(network)]
use anyhow::Result;
use io_free::app;
#[cfg(network)]
use io_free::run::Run;
#[cfg(network)]
use io_net::connect::NetProfile;
#[cfg(network)]
use io_net_std::{proxy::NetProxy, view::NetView};
#[cfg(all(
    feature = "notify",
    not(any(target_os = "macos", target_os = "windows"))
))]
use io_notify_dbus as notify;
#[cfg(all(feature = "notify", any(target_os = "macos", target_os = "windows")))]
use io_notify_rust as notify;
#[cfg(network)]
use pimalaya_config::{
    net::{ProxyConfig, TlsConfig, view::profile_view},
    secret::SecretResolver,
};

#[cfg(network)]
use crate::app::net::NET_TIMEOUT;
#[cfg(not(feature = "notify"))]
use crate::app::unbuilt as notify;

app! {
    #[cfg(network)]
    net: crate::app::net;
    env: io_env_std;
    fs: io_fs_std;
    process: io_process_std;
    notify: crate::app::notify;
    time: crate::app::clock;
    #[cfg(feature = "imap")]
    random: io_random_std;
    events: crate::app::events;
}

/// The time module: carillon's own [`time`] with a network backend, its
/// waits ending at a shutdown, io-time-std's otherwise.
pub mod clock {
    #[cfg(network)]
    pub use crate::app::time::{Module, Slot};
    #[cfg(not(network))]
    pub use io_time_std::{Module, Slot};
}

/// The view [`boot`] builds its apps from.
#[cfg(network)]
static BOOT: LazyLock<Arc<AppView>> = LazyLock::new(Arc::default);

/// What an [`App`] is built from: the network settings of one backend,
/// how long its server may stay silent, and the shutdown its waits look
/// at.
#[cfg(network)]
#[derive(Debug)]
pub struct AppView {
    /// The backend's TLS and proxy as profile 0, a connect and a write
    /// bounded at [`NET_TIMEOUT`].
    pub net: Arc<NetView>,
    /// How long a read asking no deadline waits at most, for ever when
    /// `None`.
    pub silence: Option<Duration>,
    /// Set once a shutdown is requested.
    pub shutdown: Arc<AtomicBool>,
}

#[cfg(network)]
impl AppView {
    /// The view of one connection of a backend reading `tls` and `proxy`,
    /// its reads waiting `silence` at most and looking at `shutdown`. The
    /// proxy password is resolved through `resolver` once the URL parses
    /// and a username goes with it: a table refused runs no command.
    pub fn new(
        tls: &TlsConfig,
        proxy: Option<&ProxyConfig>,
        resolver: &mut SecretResolver,
        shutdown: &Arc<AtomicBool>,
        silence: Option<Duration>,
    ) -> Result<Self> {
        if let Some(proxy) = proxy
            && let Some(password) = &proxy.password
            && proxy.username.is_some()
            && NetProxy::from_url(&proxy.url).is_ok()
        {
            boot().run(|io| resolver.resolve(io, password))?;
        }

        let profile = profile_view(tls, proxy, resolver)?;

        Ok(Self {
            net: Arc::new(NetView {
                profiles: BTreeMap::from([(NetProfile::default(), profile)]),
                ..net_view()
            }),
            silence,
            shutdown: shutdown.clone(),
        })
    }
}

#[cfg(network)]
impl Default for AppView {
    fn default() -> Self {
        Self {
            net: Arc::new(net_view()),
            silence: None,
            shutdown: Arc::default(),
        }
    }
}

/// What [`App::new`] takes: one shared view, which each module needing it
/// clones.
#[cfg(network)]
struct AppShared(Arc<AppView>);

#[cfg(network)]
impl AsRef<Arc<AppView>> for AppShared {
    fn as_ref(&self) -> &Arc<AppView> {
        &self.0
    }
}

impl App<'_> {
    /// Builds the modules from `view`, the terminal lent to a secret
    /// command so that it can prompt.
    #[cfg(network)]
    pub fn from_view(view: impl Into<Arc<AppView>>) -> Self {
        let mut app = Self::new(&AppShared(view.into()));
        app.modules.process.terminal = true;
        app
    }
}

/// An app reaching no network, built from a default view, the terminal
/// lent to a secret command.
pub fn boot() -> App<'static> {
    #[cfg(network)]
    let app = App::from_view(BOOT.clone());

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

#[cfg(all(test, network, unix))]
mod tests {
    use std::{fs, sync::Arc};

    use pimalaya_config::{
        net::{ProxyConfig, TlsConfig},
        secret::SecretResolver,
    };
    use tempfile::tempdir;
    use toml::from_str;

    use crate::app::AppView;

    /// The view of each connection runs the proxy password command again,
    /// as the connection resolves its credential again.
    #[test]
    fn each_connection_resolves_the_proxy_password_again() {
        let dir = tempdir().unwrap();
        let runs = dir.path().join("runs");
        let proxy: ProxyConfig = from_str(&format!(
            "url = \"http://127.0.0.1:1\"\nusername = \"u\"\n\
             password.command = \"echo run >> '{}'; echo p\"\n",
            runs.display()
        ))
        .unwrap();
        let tls = TlsConfig::default();
        let shutdown = Arc::default();

        for _ in 0..2 {
            let resolver = &mut SecretResolver::new();
            AppView::new(&tls, Some(&proxy), resolver, &shutdown, None).unwrap();
        }

        let runs = fs::read_to_string(&runs).unwrap();
        assert_eq!(2, runs.lines().count(), "{runs}");
    }
}
