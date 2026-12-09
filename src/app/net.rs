//! # Net
//!
//! Carillon's net module: io-free-hosts' [`NetHostStd`], deciding each
//! connection's route from the [`AppView`], each read cut in slices of
//! [`SLICE`] that look at the shutdown flag.
//!
//! A read asking no deadline waits the view's silence at most, then fails
//! timed out, and the module remembers it so its caller can say the
//! server went silent ([`NetSilent`]), until the next connection or read.
//! A read asking a zero timeout is the HTTP layer's probe of an idle
//! connection and goes to the network as asked. The connect, the TLS
//! handshake and each write wait [`NET_TIMEOUT`] at most.

use std::{
    error::Error,
    fmt,
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use io_free::{
    app::{self, Serve},
    buffer::HostBuffers,
    env::EnvGet,
    io::Io,
    net::{
        Handle, Net, NetError, NetIo, NetOpenIo, NetRead, NetYield, datagram::DatagramIo,
        tls::NetTlsAccept,
    },
    pump::Answer,
    slot,
    vocab::{Vocab, Yields},
};
use io_free_hosts::net::std::NetHostStd;

use crate::app::AppView;
#[cfg(all(test, api))]
use crate::http_script::Script;

/// How long a connect, a TLS handshake or a write waits for the server.
pub const NET_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a request may go unanswered, not a byte read, before its
/// connection is taken for dead and the request fails.
#[cfg(not(test))]
#[cfg_attr(not(any(feature = "imap", dav, api)), allow(dead_code))]
pub const SILENCE: Duration = Duration::from_secs(60);
/// The same, short enough for a test to wait it out.
#[cfg(test)]
#[cfg_attr(not(any(feature = "imap", dav, api)), allow(dead_code))]
pub const SILENCE: Duration = Duration::from_secs(2);

/// How long a read sits on its socket before it looks at the shutdown
/// flag again.
#[cfg(not(test))]
pub const SLICE: Duration = Duration::from_secs(1);
/// The same, short enough for a test to see several.
#[cfg(test)]
pub const SLICE: Duration = Duration::from_millis(100);

/// The network of one app: its sockets, its shutdown flag and how long
/// its server may stay silent.
pub struct AppNet {
    host: AppNetHost,
    shutdown: Arc<AtomicBool>,
    silence: Option<Duration>,
    silent: Option<Duration>,
}

impl AppNet {
    /// Lets a read asking no deadline wait `silence` at most from now on,
    /// for ever when `None`.
    #[cfg(feature = "jmap")]
    pub fn set_silence(&mut self, silence: Option<Duration>) {
        self.silence = silence;
    }

    /// The silence the last read failed on, if it failed on one and no
    /// connection or read came since.
    pub fn silent(&self) -> Option<NetSilent> {
        self.silent.map(NetSilent)
    }

    /// Forgets the silence a read failed on, before a new request runs,
    /// so its failure is never labelled by an earlier one.
    pub fn forget_silence(&mut self) {
        self.silent = None;
    }

    /// Answers the network with `script` instead of sockets, for a test.
    #[cfg(all(test, api))]
    pub fn script(&mut self, script: Script) {
        self.host = AppNetHost::Script(script);
    }

    /// Reads `handle` in slices until bytes come, `timeout` or the silence
    /// passes, or a shutdown is requested.
    fn read(
        &mut self,
        handle: Handle,
        spare: &mut [u8],
        timeout: Option<Duration>,
    ) -> Result<usize, NetError> {
        let wait = timeout.or(self.silence);
        let deadline = wait.and_then(|wait| Instant::now().checked_add(wait));

        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return Err(NetError::Interrupted);
            }

            let step = match deadline {
                None => SLICE,
                Some(deadline) => match deadline.checked_duration_since(Instant::now()) {
                    Some(left) if !left.is_zero() => left.min(SLICE),
                    _ => {
                        if timeout.is_none() {
                            self.silent = self.silence;
                        }

                        return Err(NetError::TimedOut);
                    }
                },
            };

            let read = match &mut self.host {
                AppNetHost::Std(host) => host.read(handle, spare, Some(step)),
                #[cfg(all(test, api))]
                AppNetHost::Script(_) => unreachable!("a script answers its own reads"),
            };

            match read {
                Err(NetError::TimedOut) => continue,
                read => return read,
            }
        }
    }
}

/// Built from the [`AppView`]: its network settings, its silence and its
/// shutdown flag.
impl app::Module<'_> for AppNet {
    type Vocab = Net;
    type View = Arc<AppView>;

    fn new(view: Arc<AppView>) -> Self {
        Self {
            host: AppNetHost::Std(NetHostStd::new(view.net.clone())),
            shutdown: view.shutdown.clone(),
            silence: view.silence,
            silent: None,
        }
    }
}

/// Serves io-free's network group as io-free-hosts' module does, a read
/// asking no zero timeout in slices.
impl<V> Serve<Net, V> for AppNet
where
    V: NetIo + NetOpenIo + DatagramIo + Yields<NetTlsAccept> + Yields<EnvGet>,
{
    fn serve<B: HostBuffers>(&mut self, ask: NetYield, mut answer: Answer<'_, V, B>) {
        #[cfg(all(test, api))]
        if let AppNetHost::Script(script) = &mut self.host {
            return script.answer(ask, answer);
        }

        let params = match ask {
            NetYield::Read(params) if params.timeout != Some(Duration::ZERO) => params,
            ask => {
                if matches!(ask, NetYield::Open(_) | NetYield::Read(_)) {
                    self.silent = None;
                }

                return match &mut self.host {
                    AppNetHost::Std(host) => host.serve(ask, answer),
                    #[cfg(all(test, api))]
                    AppNetHost::Script(_) => unreachable!("a script answers every request"),
                };
            }
        };

        self.silent = None;

        let read = match answer.spare(params.handle) {
            Ok(spare) => self.read(params.handle, spare, params.timeout),
            Err(err) => Err(err.into()),
        };

        match read {
            Ok(n) => answer.filled(params.handle, n),
            Err(err) => answer.fail::<NetRead>(err),
        }
    }

    fn front(
        &self,
        io: Io<V>,
        ask: NetYield,
    ) -> Result<impl Future<Output = <V as Vocab>::Output<'static>> + use<V>, NetYield> {
        match &self.host {
            AppNetHost::Std(host) => host.front(io, ask),
            #[cfg(all(test, api))]
            AppNetHost::Script(_) => Err(ask),
        }
    }
}

/// The module `app!` reads.
pub type Module<'a> = AppNet;

/// Its slot.
pub type Slot = slot::Net;

/// A server that sent nothing for as long as its app allows.
#[derive(Clone, Copy, Debug)]
pub struct NetSilent(pub Duration);

impl fmt::Display for NetSilent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Server sent nothing for {} seconds", self.0.as_secs())
    }
}

impl Error for NetSilent {}

/// What answers the network: sockets, or a script in a test.
enum AppNetHost {
    /// io-free-hosts' module, over real sockets.
    Std(NetHostStd),
    /// A script answering canned responses.
    #[cfg(all(test, api))]
    Script(Script),
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write,
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };

    use io_free::{
        net::{
            NetError, ReadView,
            connect::{NetEndpoint, NetProfile},
        },
        run::Run,
    };
    use io_free_hosts::net::proxy::NetProxy;

    use crate::{
        app::{App, AppView, net::*},
        poll,
    };

    /// A peer accepting one connection and writing nothing until `after`,
    /// then `bytes`, returning its port.
    fn peer(after: Duration, bytes: &'static [u8]) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            thread::sleep(after);
            let _ = stream.write_all(bytes);
            thread::sleep(Duration::from_secs(5));
        });

        port
    }

    /// A view connecting directly, its reads waiting `silence` at most.
    fn view(silence: Option<Duration>) -> AppView {
        let mut view = AppView {
            silence,
            ..AppView::default()
        };

        let profile = Arc::make_mut(&mut view.net)
            .profiles
            .get_mut(&NetProfile::default())
            .unwrap();
        profile.proxy = NetProxy::None;
        view
    }

    fn endpoint(port: u16) -> NetEndpoint {
        NetEndpoint::Tcp {
            host: String::from("127.0.0.1"),
            port,
        }
    }

    /// Connects to `port`, then reads once with `timeout`.
    fn read_once(app: &mut App, port: u16, timeout: Option<Duration>) -> Result<Vec<u8>, NetError> {
        app.run(|io| async move {
            let handle = io.connect(endpoint(port), NetProfile::default()).await?;
            let bytes = |view: ReadView<'_>| view.data().to_vec();

            match timeout {
                Some(timeout) => io.read_timeout(handle, timeout, bytes).await,
                None => io.read(handle, bytes).await,
            }
        })
    }

    /// A read asking no deadline waits through its slices for bytes
    /// coming later than one slice.
    #[test]
    fn a_read_waits_through_its_slices() {
        let port = peer(SLICE * 3, b"hello");
        let view = view(Some(Duration::from_secs(5)));
        let mut app = App::from_view(view);

        let read = read_once(&mut app, port, None);
        assert_eq!(b"hello".to_vec(), read.unwrap());
        assert!(app.modules.net.silent().is_none());
    }

    /// A silent peer fails the read once the silence passed, and the app
    /// says it went silent.
    #[test]
    fn a_silent_peer_fails_the_read_at_its_silence() {
        let port = peer(Duration::from_secs(10), b"");
        let view = view(Some(SLICE * 3));
        let mut app = App::from_view(view);
        let started = Instant::now();

        let read = read_once(&mut app, port, None);
        assert!(matches!(read, Err(NetError::TimedOut)), "{read:?}");
        assert!(started.elapsed() < Duration::from_secs(2));

        let silent = app.modules.net.silent().expect("the silence told");
        assert_eq!("Server sent nothing for 0 seconds", silent.to_string());
    }

    /// A read asking its own timeout times out at it, which is no
    /// silence of the server.
    #[test]
    fn a_read_asking_a_timeout_is_no_silence() {
        let port = peer(Duration::from_secs(10), b"");
        let view = view(None);
        let mut app = App::from_view(view);

        let read = read_once(&mut app, port, Some(SLICE * 2));
        assert!(matches!(read, Err(NetError::TimedOut)), "{read:?}");
        assert!(app.modules.net.silent().is_none());
    }

    /// A shutdown requested while a read waits interrupts it within a
    /// slice, an app with no silence included.
    #[test]
    fn a_shutdown_interrupts_a_read_within_a_slice() {
        let port = peer(Duration::from_secs(10), b"");
        let view = view(None);
        let shutdown = view.shutdown.clone();
        let mut app = App::from_view(view);

        thread::spawn(move || {
            thread::sleep(SLICE * 2);
            poll::stop(&shutdown);
        });

        let started = Instant::now();
        let read = read_once(&mut app, port, None);
        assert!(matches!(read, Err(NetError::Interrupted)), "{read:?}");
        assert!(started.elapsed() < SLICE * 4, "{:?}", started.elapsed());
    }

    /// A zero-timeout read goes to the socket as asked: a hundred of them
    /// on an idle connection take no slice each.
    #[test]
    fn zero_timeout_reads_wait_for_nothing() {
        let port = peer(Duration::from_secs(10), b"");
        let view = view(Some(Duration::from_secs(5)));
        let mut app = App::from_view(view);

        let (timed_out, elapsed) = app.run(|io| async move {
            let handle = io.connect(endpoint(port), NetProfile::default());
            let handle = handle.await.unwrap();
            let started = Instant::now();
            let mut timed_out = 0;

            for _ in 0..100 {
                let read = io.read_timeout(handle, Duration::ZERO, |_| ()).await;
                if matches!(read, Err(NetError::TimedOut)) {
                    timed_out += 1;
                }
            }

            (timed_out, started.elapsed())
        });

        assert_eq!(100, timed_out);
        assert!(elapsed < Duration::from_millis(50), "{elapsed:?}");
    }

    /// A listening port whose accept queue is full, so the kernel drops a
    /// new connection's SYN and its connect never completes, beside the
    /// streams holding the queue.
    #[cfg(unix)]
    fn full() -> (u16, TcpListener, Vec<std::net::TcpStream>) {
        use std::os::fd::AsRawFd;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        // SAFETY: the listener's own open descriptor, its backlog changed.
        let listened = unsafe { libc::listen(listener.as_raw_fd(), 0) };
        assert_eq!(0, listened);

        let addr = listener.local_addr().unwrap();
        let mut queued = Vec::new();

        loop {
            match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
                Ok(stream) if queued.len() < 8 => queued.push(stream),
                Ok(_) => panic!("the accept queue of {addr} never fills"),
                Err(err) if err.kind() == std::io::ErrorKind::TimedOut => break,
                Err(err) => panic!("{err}"),
            }
        }

        (addr.port(), listener, queued)
    }

    /// A connect the server never completes fails at the deadline.
    #[cfg(unix)]
    #[test]
    fn a_connect_never_completed_fails_at_the_deadline() {
        let (port, _listener, _queued) = full();
        let mut view = view(None);
        Arc::make_mut(&mut view.net).connect_timeout = Some(Duration::from_millis(300));
        let mut app = App::from_view(view);

        let started = Instant::now();
        let connected = app.run(|io| io.connect(endpoint(port), NetProfile::default()));

        assert!(
            matches!(connected, Err(NetError::TimedOut)),
            "{connected:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A write to a peer that reads nothing fails at the deadline.
    #[test]
    fn a_write_to_a_peer_not_reading_fails_at_the_deadline() {
        let port = peer(Duration::from_secs(30), b"");
        let (sent, got) = std::sync::mpsc::channel();

        thread::spawn(move || {
            let mut view = view(None);
            Arc::make_mut(&mut view.net).write_timeout = Some(Duration::from_millis(300));
            let mut app = App::from_view(view);

            let written = app.run(|io| async move {
                let handle = io.connect(endpoint(port), NetProfile::default()).await?;
                let bytes = vec![0; 64 * 1024 * 1024];
                io.write(handle, &[&bytes]).await
            });
            let _ = sent.send(written);
        });

        let written = got.recv_timeout(Duration::from_secs(10));
        let written = written.expect("the write ended in time");
        assert!(matches!(written, Err(NetError::TimedOut)), "{written:?}");
    }

    /// A zero-timeout read takes the bytes a peer already wrote.
    #[test]
    fn a_zero_timeout_read_takes_what_is_there() {
        let port = peer(Duration::ZERO, b"hello");
        let view = view(None);
        let mut app = App::from_view(view);

        let read = app.run(|io| async move {
            let handle = io.connect(endpoint(port), NetProfile::default()).await?;
            thread::sleep(Duration::from_millis(200));
            io.read_timeout(handle, Duration::ZERO, |view| view.data().to_vec())
                .await
        });

        assert_eq!(b"hello".to_vec(), read.unwrap());
    }
}
