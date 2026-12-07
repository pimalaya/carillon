//! # Network
//!
//! The answer every network host of carillon gives its coroutines:
//! pimalaya-stream's [`NetHost`], each read cut in slices of
//! [`SLICE`] that look at the shutdown flag.
//!
//! A read asking no deadline waits the host's silence at most, then fails
//! timed out, and the host remembers it so its caller can say the server
//! went silent ([`NetSilent`]). A read asking a zero timeout is the
//! layer's probe of an idle connection and goes to the network as asked.
//! The connect, the TLS handshake and each write wait [`NET_TIMEOUT`] at
//! most.

use std::{
    error::Error,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use io_free::{
    buffer::HostBuffers,
    net::{Handle, NetError, NetIo, NetRead, NetYield},
    pump::Answer,
};
use pimalaya_stream::{net::NetHost, proxy::Proxy, tls::Tls};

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

/// The network of one session: its sockets, its shutdown flag and how
/// long its server may stay silent.
pub struct Net {
    host: NetHost,
    shutdown: Arc<AtomicBool>,
    silence: Option<Duration>,
    silent: Option<Duration>,
}

impl Net {
    /// A network opening its streams with `tls` and `proxy`, a read
    /// asking no deadline waiting `silence` at most, for ever when `None`.
    pub fn new(
        tls: Tls,
        proxy: Proxy,
        shutdown: Arc<AtomicBool>,
        silence: Option<Duration>,
    ) -> Self {
        Self::with_deadline(tls, proxy, shutdown, silence, NET_TIMEOUT)
    }

    /// A network as [`Net::new`] builds it, a connect, a TLS handshake and
    /// a write waiting `deadline` at most.
    fn with_deadline(
        tls: Tls,
        proxy: Proxy,
        shutdown: Arc<AtomicBool>,
        silence: Option<Duration>,
        deadline: Duration,
    ) -> Self {
        let mut host = NetHost::new(tls, proxy);
        host.set_connect_timeout(Some(deadline));
        host.set_write_timeout(Some(deadline));

        Self {
            host,
            shutdown,
            silence,
            silent: None,
        }
    }

    /// Lets a read asking no deadline wait `silence` at most from now on,
    /// for ever when `None`.
    #[cfg(any(feature = "imap", feature = "jmap"))]
    pub fn set_silence(&mut self, silence: Option<Duration>) {
        self.silence = silence;
    }

    /// The silence a read failed on since [`Self::forget_silence`], if a
    /// read failed on one.
    pub fn silent(&self) -> Option<NetSilent> {
        self.silent.map(NetSilent)
    }

    /// Forgets the silence a read failed on, before a new request runs,
    /// so its failure is never labelled by an earlier one.
    pub fn forget_silence(&mut self) {
        self.silent = None;
    }

    /// Answers one network request: a read in slices, anything else as
    /// pimalaya-stream answers it.
    pub fn answer<V: NetIo, B: HostBuffers>(
        &mut self,
        ask: NetYield,
        mut answer: Answer<'_, V, B>,
    ) {
        let (handle, timeout) = match ask {
            NetYield::Read((handle, timeout)) if timeout != Some(Duration::ZERO) => {
                (handle, timeout)
            }
            ask => return self.host.answer(ask, answer),
        };

        let read = match answer.spare(handle) {
            Ok(spare) => self.read(handle, spare, timeout),
            Err(err) => Err(err.into()),
        };

        match read {
            Ok(n) => answer.filled(handle, n),
            Err(err) => answer.fail::<NetRead>(err),
        }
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

            match self.host.read(handle, spare, Some(step)) {
                Err(NetError::TimedOut) => continue,
                read => return read,
            }
        }
    }
}

/// A server that sent nothing for as long as its host allows.
#[derive(Clone, Copy, Debug)]
pub struct NetSilent(pub Duration);

impl fmt::Display for NetSilent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Server sent nothing for {} seconds", self.0.as_secs())
    }
}

impl Error for NetSilent {}

#[cfg(test)]
mod tests {
    use std::{
        io::Write,
        net::TcpListener,
        pin::pin,
        thread,
        time::{Duration, Instant},
    };

    use io_free::{
        buffer::ReadBuffer,
        io::Io,
        net::{NetEndpoint, NetProfile, ReadView},
        pump::{Pump, PumpState},
        vocab,
    };

    use crate::{net::*, poll};

    vocab! {
        Test, TestYield, TestOutput {
            Net(group io_free::net_group),
        }
    }

    /// Runs `coroutine` over `net` to completion.
    fn run<T>(net: &mut Net, coroutine: impl Future<Output = T>) -> T {
        let coroutine = pin!(coroutine);
        let mut buffer = ReadBuffer::new(1024, 1024);
        let mut pump = Pump::<Test, _, _>::new(coroutine, &mut buffer);

        loop {
            match pump.resume() {
                PumpState::Yielded {
                    request: TestYield::Net(ask),
                    answer,
                } => net.answer(ask, answer),
                PumpState::Complete(output) => break output,
            }
        }
    }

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

    fn net(silence: Option<Duration>) -> (Net, Arc<AtomicBool>) {
        let shutdown = Arc::new(AtomicBool::new(false));
        let net = Net::new(Tls::default(), Proxy::None, shutdown.clone(), silence);
        (net, shutdown)
    }

    /// Connects to `port`, then reads once with `timeout`.
    async fn read_once(port: u16, timeout: Option<Duration>) -> Result<Vec<u8>, NetError> {
        let io = Io::<Test>::new();
        let endpoint = NetEndpoint::Tcp {
            host: String::from("127.0.0.1"),
            port,
        };
        let handle = io.connect(endpoint, NetProfile::default()).await?;
        let bytes = |view: ReadView<'_>| view.data().to_vec();

        match timeout {
            Some(timeout) => io.read_timeout(handle, timeout, bytes).await,
            None => io.read(handle, bytes).await,
        }
    }

    /// A read asking no deadline waits through its slices for bytes
    /// coming later than one slice.
    #[test]
    fn a_read_waits_through_its_slices() {
        let port = peer(SLICE * 3, b"hello");
        let (mut net, _) = net(Some(Duration::from_secs(5)));

        let read = run(&mut net, read_once(port, None));
        assert_eq!(b"hello".to_vec(), read.unwrap());
        assert!(net.silent().is_none());
    }

    /// A silent peer fails the read once the host's silence passed, and
    /// the host says it went silent.
    #[test]
    fn a_silent_peer_fails_the_read_at_its_silence() {
        let port = peer(Duration::from_secs(10), b"");
        let (mut net, _) = net(Some(SLICE * 3));
        let started = Instant::now();

        let read = run(&mut net, read_once(port, None));
        assert!(matches!(read, Err(NetError::TimedOut)), "{read:?}");
        assert!(started.elapsed() < Duration::from_secs(2));

        let silent = net.silent().expect("the silence told");
        assert_eq!("Server sent nothing for 0 seconds", silent.to_string());
    }

    /// A read asking its own timeout times out at it, which is no
    /// silence of the server.
    #[test]
    fn a_read_asking_a_timeout_is_no_silence() {
        let port = peer(Duration::from_secs(10), b"");
        let (mut net, _) = net(None);

        let read = run(&mut net, read_once(port, Some(SLICE * 2)));
        assert!(matches!(read, Err(NetError::TimedOut)), "{read:?}");
        assert!(net.silent().is_none());
    }

    /// A shutdown requested while a read waits interrupts it within a
    /// slice, a host with no silence included.
    #[test]
    fn a_shutdown_interrupts_a_read_within_a_slice() {
        let port = peer(Duration::from_secs(10), b"");
        let (mut net, shutdown) = net(None);

        thread::spawn(move || {
            thread::sleep(SLICE * 2);
            poll::stop(&shutdown);
        });

        let started = Instant::now();
        let read = run(&mut net, read_once(port, None));
        assert!(matches!(read, Err(NetError::Interrupted)), "{read:?}");
        assert!(started.elapsed() < SLICE * 4, "{:?}", started.elapsed());
    }

    /// A zero-timeout read goes to the socket as asked: a hundred of them
    /// on an idle connection take no slice each.
    #[test]
    fn zero_timeout_reads_wait_for_nothing() {
        let port = peer(Duration::from_secs(10), b"");
        let (mut net, _) = net(Some(Duration::from_secs(5)));
        let io = Io::<Test>::new();

        let (timed_out, elapsed) = run(&mut net, async move {
            let endpoint = NetEndpoint::Tcp {
                host: String::from("127.0.0.1"),
                port,
            };
            let handle = io.connect(endpoint, NetProfile::default()).await.unwrap();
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
        // SAFETY: the descriptor is the listener's own, open for as long
        // as `listener` lives; listen only changes its backlog.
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
        let shutdown = Arc::new(AtomicBool::new(false));
        let deadline = Duration::from_millis(300);
        let mut net = Net::with_deadline(Tls::default(), Proxy::None, shutdown, None, deadline);
        let io = Io::<Test>::new();

        let started = Instant::now();
        let connected = run(&mut net, async move {
            let endpoint = NetEndpoint::Tcp {
                host: String::from("127.0.0.1"),
                port,
            };
            io.connect(endpoint, NetProfile::default()).await
        });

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
        let shutdown = Arc::new(AtomicBool::new(false));
        let deadline = Duration::from_millis(300);
        let mut net = Net::with_deadline(Tls::default(), Proxy::None, shutdown, None, deadline);
        let io = Io::<Test>::new();
        let (sent, got) = std::sync::mpsc::channel();

        thread::spawn(move || {
            let written = run(&mut net, async move {
                let endpoint = NetEndpoint::Tcp {
                    host: String::from("127.0.0.1"),
                    port,
                };
                let handle = io.connect(endpoint, NetProfile::default()).await?;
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
        let (mut net, _) = net(None);
        let io = Io::<Test>::new();

        let read = run(&mut net, async move {
            let endpoint = NetEndpoint::Tcp {
                host: String::from("127.0.0.1"),
                port,
            };
            let handle = io.connect(endpoint, NetProfile::default()).await?;
            thread::sleep(Duration::from_millis(200));
            io.read_timeout(handle, Duration::ZERO, |view| view.data().to_vec())
                .await
        });

        assert_eq!(b"hello".to_vec(), read.unwrap());
    }
}
