//! # Net
//!
//! Carillon's net module: io-net-std's [`NetHostStd`], deciding each
//! connection's route from the [`AppView`], each read cut in slices of
//! [`SLICE`] that look at the shutdown flag. An app whose connections
//! follow one another (the IMAP watch) can have the view built again at
//! each connection but the first ([`AppNet::renew`]), so its proxy
//! password is resolved anew at each reconnection.
//!
//! A read asking no deadline waits the view's silence at most, then fails
//! timed out, and the module remembers it so its caller can say the
//! server went silent ([`NetSilent`]), until the next connection or read.
//! A read asking a zero timeout is the HTTP layer's probe of an idle
//! connection and goes to the network as asked. The connect, the TLS
//! handshake and each write wait [`NET_TIMEOUT`] at most.

use std::{
    cell::{Cell, RefCell},
    error, fmt,
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use anyhow::Error;
use io_env::EnvGet;
use io_free::{
    app::{self, Serve},
    buffer::{Handle, HostBuffers},
    io::Io,
    pump::Answer,
    vocab::{Vocab, Yields},
};
use io_net::{
    Net, NetAnswer, NetError, NetIo, NetOpenIo, NetRead, NetSlot, NetYield, connect::NetConnect,
    datagram::DatagramIo, tls::NetTlsAccept,
};
use io_net_std::{NetHostStd, view::NetView};

use crate::app::AppView;
#[cfg(all(test, feature = "gmail"))]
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
pub const SLICE: Duration = Duration::from_secs(1);

/// What builds the view of an app's network again, its proxy password
/// resolved anew.
pub type AppNetRenew = Box<dyn FnMut() -> anyhow::Result<Arc<NetView>> + Send>;

/// The network of one app: its sockets, its shutdown flag, how long its
/// server may stay silent, and what builds its view again.
pub struct AppNet {
    host: RefCell<AppNetHost>,
    shutdown: Arc<AtomicBool>,
    silence: Silence,
    renew: RefCell<Option<AppNetRenew>>,
    connected: Cell<bool>,
}

impl AppNet {
    /// The silence the last read failed on, if it failed on one and no
    /// connection or read came since.
    pub fn silent(&self) -> Option<NetSilent> {
        self.silence.silent()
    }

    /// Forgets the silence a read failed on, before a new request runs,
    /// so its failure is never labelled by an earlier one.
    pub fn forget_silence(&mut self) {
        self.silence.reset();
    }

    /// Answers the network with `script` instead of sockets, for a test.
    #[cfg(all(test, feature = "gmail"))]
    pub fn script(&mut self, script: Script) {
        *self.host.get_mut() = AppNetHost::Script(script);
    }

    /// Builds the view again with `renew` at each connection but the
    /// first, before it connects, every stream of the earlier view
    /// dropped: for an app holding one connection at a time, the next
    /// opened once the last is closed.
    #[cfg_attr(not(feature = "imap"), allow(dead_code))]
    pub fn renew(&mut self, renew: AppNetRenew) {
        *self.renew.get_mut() = Some(renew);
    }

    /// Builds the view again when a renewal is set and a connection was
    /// opened before, a failure to build it failing the connection.
    fn renewed(&self) -> Result<(), NetError> {
        if !self.connected.replace(true) {
            return Ok(());
        }

        let mut renew = self.renew.borrow_mut();
        let Some(renew) = renew.as_mut() else {
            return Ok(());
        };

        let view =
            renew().map_err(|err| NetError::Failed(Arc::from(err.into_boxed_dyn_error())))?;
        *self.host.borrow_mut() = AppNetHost::Std(NetHostStd::new(view));
        Ok(())
    }

    /// Reads `handle` in slices until bytes come, `timeout` or the silence
    /// passes, or a shutdown is requested.
    fn read(
        &mut self,
        handle: Handle,
        spare: &mut [u8],
        timeout: Option<Duration>,
    ) -> Result<usize, NetError> {
        let wait = timeout.or(self.silence.allowed);
        let deadline = wait.and_then(|wait| Instant::now().checked_add(wait));

        loop {
            let shutdown = self.shutdown.load(Ordering::SeqCst);
            let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));

            let step = match read_step(shutdown, left, SLICE) {
                ReadStep::Interrupted => return Err(NetError::Interrupted),
                ReadStep::TimedOut => {
                    self.silence.timed_out(timeout);
                    return Err(NetError::TimedOut);
                }
                ReadStep::Wait(step) => step,
            };

            let read = match self.host.get_mut() {
                AppNetHost::Std(host) => host.read(handle, spare, Some(step)),
                #[cfg(all(test, feature = "gmail"))]
                AppNetHost::Script(_) => unreachable!("a script answers its own reads"),
            };

            match read {
                Err(NetError::TimedOut) => continue,
                read => return read,
            }
        }
    }
}

/// What a read does next, looking at its shutdown flag and its deadline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadStep {
    /// A shutdown was requested: the read fails interrupted.
    Interrupted,
    /// The read waits on its socket that long at most, then looks again.
    Wait(Duration),
    /// The deadline passed: the read fails timed out.
    TimedOut,
}

/// What a read does next: interrupted once `shutdown` is set, timed out
/// once its deadline passed, `left` being the time to it (none for a read
/// with no deadline), else waiting a `slice` at most, less when the
/// deadline comes first.
pub fn read_step(shutdown: bool, left: Option<Duration>, slice: Duration) -> ReadStep {
    match left {
        _ if shutdown => ReadStep::Interrupted,
        None => ReadStep::Wait(slice),
        Some(left) if left.is_zero() => ReadStep::TimedOut,
        Some(left) => ReadStep::Wait(left.min(slice)),
    }
}

/// Whether a read asking `timeout` is cut in slices: any but a zero
/// timeout, the HTTP layer's probe of an idle connection, which goes to
/// the network as asked.
pub fn sliced(timeout: Option<Duration>) -> bool {
    timeout != Some(Duration::ZERO)
}

/// How long a read asking no deadline may wait, and the silence the last
/// read failed on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Silence {
    /// How long a read asking no deadline waits at most, for ever when
    /// `None`.
    pub allowed: Option<Duration>,
    /// The silence the last read failed on, until a connection or a read
    /// comes.
    pub failed_on: Option<Duration>,
}

impl Silence {
    /// Forgets the silence a read failed on: a connection opens, a read
    /// starts, or a new request runs.
    pub fn reset(&mut self) {
        self.failed_on = None;
    }

    /// Records a read timing out, which is the server's silence only when
    /// the read `asked` no timeout of its own.
    pub fn timed_out(&mut self, asked: Option<Duration>) {
        if asked.is_none() {
            self.failed_on = self.allowed;
        }
    }

    /// The silence the last read failed on, if any.
    pub fn silent(&self) -> Option<NetSilent> {
        self.failed_on.map(NetSilent)
    }
}

/// `err`, the server's `silent` named above it when a read failed on it.
pub fn labelled(err: Error, silent: Option<NetSilent>) -> Error {
    match silent {
        Some(silent) => err.context(silent),
        None => err,
    }
}

/// Built from the [`AppView`]: its network settings, its silence and its
/// shutdown flag.
impl app::Module<'_> for AppNet {
    type Vocab = Net;
    type View = Arc<AppView>;

    fn new(view: Arc<AppView>) -> Self {
        Self {
            host: RefCell::new(AppNetHost::Std(NetHostStd::new(view.net.clone()))),
            shutdown: view.shutdown.clone(),
            silence: Silence {
                allowed: view.silence,
                failed_on: None,
            },
            renew: RefCell::default(),
            connected: Cell::new(false),
        }
    }
}

/// Serves io-net's network group as io-net-std's module does, a read
/// asking no zero timeout in slices.
impl<V> Serve<Net, V> for AppNet
where
    V: NetIo + NetOpenIo + DatagramIo + Yields<NetTlsAccept> + Yields<EnvGet>,
{
    fn serve<B: HostBuffers>(&mut self, ask: NetYield, mut answer: Answer<'_, V, B>) {
        #[cfg(all(test, feature = "gmail"))]
        if let AppNetHost::Script(script) = self.host.get_mut() {
            return script.answer(ask, answer);
        }

        let params = match ask {
            NetYield::Read(params) if sliced(params.timeout) => params,
            ask => {
                if matches!(ask, NetYield::Open(_) | NetYield::Read(_)) {
                    self.silence.reset();
                }

                return match self.host.get_mut() {
                    AppNetHost::Std(host) => host.serve(ask, answer),
                    #[cfg(all(test, feature = "gmail"))]
                    AppNetHost::Script(_) => unreachable!("a script answers every request"),
                };
            }
        };

        self.silence.reset();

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
        if matches!(ask, NetYield::Connect(_))
            && let Err(err) = self.renewed()
        {
            let failed = <V as Yields<NetConnect>>::reply(Err(err));
            return Ok(AppNetFront::Failed(Some(failed)));
        }

        match &*self.host.borrow() {
            AppNetHost::Std(host) => host
                .front(io, ask)
                .map(|front| AppNetFront::Host(Box::pin(front))),
            #[cfg(all(test, feature = "gmail"))]
            AppNetHost::Script(_) => Err(ask),
        }
    }
}

/// What a connection runs: io-net-std's, or the failure to build the view
/// again, answered at once.
enum AppNetFront<F: Future> {
    /// io-net-std's coroutine.
    Host(Pin<Box<F>>),
    /// The answer, taken once.
    Failed(Option<F::Output>),
}

/// Nothing is pinned in place: the coroutine is pinned in its own box, and
/// the answer is never pinned.
impl<F: Future> Unpin for AppNetFront<F> {}

impl<F: Future> Future for AppNetFront<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        match Pin::get_mut(self) {
            Self::Host(front) => front.as_mut().poll(cx),
            Self::Failed(failed) => Poll::Ready(failed.take().expect("polled once answered")),
        }
    }
}

/// The module `app!` reads.
pub type Module<'a> = AppNet;

/// Its slot.
pub type Slot = NetSlot;

/// A server that sent nothing for as long as its app allows.
#[derive(Clone, Copy, Debug)]
pub struct NetSilent(pub Duration);

impl fmt::Display for NetSilent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Server sent nothing for {} seconds", self.0.as_secs())
    }
}

impl error::Error for NetSilent {}

/// What answers the network: sockets, or a script in a test.
enum AppNetHost {
    /// io-net-std's module, over real sockets.
    Std(NetHostStd),
    /// A script answering canned responses.
    #[cfg(all(test, feature = "gmail"))]
    Script(Script),
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    #[cfg(target_os = "linux")]
    use std::{io::ErrorKind, net::TcpStream, os::fd::AsRawFd, time::Instant};
    #[cfg(unix)]
    use std::{net::TcpListener, sync::atomic::AtomicUsize};

    use anyhow::anyhow;
    #[cfg(unix)]
    use io_free::run::Run;
    #[cfg(unix)]
    use io_net::{
        NetAsk, NetError,
        connect::{NetEndpoint, NetProfile},
    };
    #[cfg(unix)]
    use io_net_std::proxy::NetProxy;

    use crate::app::net::*;
    #[cfg(unix)]
    use crate::app::{App, AppView};

    /// A read with no deadline waits one slice, and one with time left
    /// waits a slice at most, less when its deadline comes first.
    #[test]
    fn a_read_waits_a_slice_at_most_while_time_is_left() {
        let slice = Duration::from_secs(1);

        assert_eq!(ReadStep::Wait(slice), read_step(false, None, slice));

        let left = Some(Duration::from_secs(5));
        assert_eq!(ReadStep::Wait(slice), read_step(false, left, slice));

        let left = Some(Duration::from_millis(300));
        let step = read_step(false, left, slice);
        assert_eq!(ReadStep::Wait(Duration::from_millis(300)), step);
    }

    /// A read whose deadline passed times out, and a read asking no
    /// timeout of its own records the silence it failed on, which renders
    /// as the server's.
    #[test]
    fn a_read_past_its_silence_times_out_and_says_so() {
        let slice = Duration::from_secs(1);
        let step = read_step(false, Some(Duration::ZERO), slice);
        assert_eq!(ReadStep::TimedOut, step);

        let mut silence = Silence {
            allowed: Some(Duration::from_secs(3)),
            failed_on: None,
        };
        silence.timed_out(None);

        let silent = silence.silent().expect("the silence told");
        assert_eq!("Server sent nothing for 3 seconds", silent.to_string());
    }

    /// A read timing out at a timeout of its own is no silence of the
    /// server.
    #[test]
    fn a_read_asking_a_timeout_is_no_silence() {
        let mut silence = Silence {
            allowed: Some(Duration::from_secs(3)),
            failed_on: None,
        };
        silence.timed_out(Some(Duration::from_millis(200)));

        assert!(silence.silent().is_none());
    }

    /// A shutdown interrupts a read before it waits again, its deadline
    /// passed or not, a read with no deadline included.
    #[test]
    fn a_shutdown_interrupts_a_read_before_its_next_slice() {
        let slice = Duration::from_secs(1);

        assert_eq!(ReadStep::Interrupted, read_step(true, None, slice));
        let left = Some(Duration::from_secs(5));
        assert_eq!(ReadStep::Interrupted, read_step(true, left, slice));
        let left = Some(Duration::ZERO);
        assert_eq!(ReadStep::Interrupted, read_step(true, left, slice));
    }

    /// A read asking a zero timeout, the HTTP layer's probe, goes to the
    /// network as asked; any other is sliced.
    #[test]
    fn zero_timeout_reads_are_not_sliced() {
        assert!(!sliced(Some(Duration::ZERO)));
        assert!(sliced(None));
        assert!(sliced(Some(Duration::from_millis(1))));
    }

    /// The silence a read failed on labels that read's request alone:
    /// forgotten once a new one starts, a later failure is not taken for a
    /// silent server.
    #[test]
    fn a_silence_labels_its_own_request_alone() {
        let mut silence = Silence {
            allowed: Some(Duration::from_secs(2)),
            failed_on: None,
        };
        silence.timed_out(None);

        let silent = labelled(anyhow!("read failed"), silence.silent());
        assert!(format!("{silent:#}").contains("sent nothing"), "{silent:#}");

        silence.reset();
        let ended = labelled(anyhow!("stream ended"), silence.silent());
        let ended = format!("{ended:#}");
        assert!(!ended.contains("sent nothing"), "{ended}");
        assert_eq!("stream ended", ended);
    }

    /// A view connecting directly, its reads waiting `silence` at most.
    #[cfg(unix)]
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

    #[cfg(unix)]
    fn endpoint(port: u16) -> NetEndpoint {
        NetEndpoint::Tcp {
            host: String::from("127.0.0.1"),
            port,
        }
    }

    /// A listening port whose accept queue is full, so the kernel drops a
    /// new connection's SYN and its connect never completes, beside the
    /// streams holding the queue.
    ///
    /// On Linux alone: macOS takes a backlog of 0 for its largest one, a
    /// queue these few streams do not fill.
    #[cfg(target_os = "linux")]
    fn full() -> (u16, TcpListener, Vec<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        // SAFETY: the listener's own open descriptor, its backlog changed.
        let listened = unsafe { libc::listen(listener.as_raw_fd(), 0) };
        assert_eq!(0, listened);

        let addr = listener.local_addr().unwrap();
        let mut queued = Vec::new();

        loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
                Ok(stream) if queued.len() < 8 => queued.push(stream),
                Ok(_) => panic!("the accept queue of {addr} never fills"),
                Err(err) if err.kind() == ErrorKind::TimedOut => break,
                Err(err) => panic!("{err}"),
            }
        }

        (addr.port(), listener, queued)
    }

    /// A connect the server never completes fails at the deadline.
    #[cfg(target_os = "linux")]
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

    /// A port nothing listens on, its connect refused.
    #[cfg(unix)]
    fn closed() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    /// A renewal builds the view again at each connection but the first,
    /// and a renewal failing fails its connection with its error.
    #[cfg(unix)]
    #[test]
    fn each_connection_but_the_first_builds_the_view_again() {
        let port = closed();
        let renewals = Arc::new(AtomicUsize::new(0));
        let counted = renewals.clone();
        let mut app = App::from_view(view(None));
        app.modules.net.renew(Box::new(move || {
            match counted.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(view(None).net),
                _ => Err(anyhow!("proxy password command failed")),
            }
        }));

        let first = app.run(|io| io.connect(endpoint(port), NetProfile::default()));
        assert!(matches!(first, Err(NetError::Failed(_))), "{first:?}");
        assert_eq!(0, renewals.load(Ordering::SeqCst));

        let second = app.run(|io| io.connect(endpoint(port), NetProfile::default()));
        assert!(matches!(second, Err(NetError::Failed(_))), "{second:?}");
        assert_eq!(1, renewals.load(Ordering::SeqCst));

        let third = app.run(|io| io.connect(endpoint(port), NetProfile::default()));
        let Err(NetError::Failed(err)) = third else {
            panic!("the failed renewal connected: {third:?}");
        };
        assert_eq!("proxy password command failed", err.to_string());
        assert_eq!(2, renewals.load(Ordering::SeqCst));
    }
}
