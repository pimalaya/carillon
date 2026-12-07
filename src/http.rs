//! # HTTP host
//!
//! The io-free host carillon runs the coroutines of io-jmap, io-webdav,
//! io-msgraph, io-gmail, io-gcal and io-gpeople on: io-http's
//! [`HttpLayer`] answering their [`Http`] requests over carillon's own
//! network ([`Net`]), its reads in slices that see a shutdown.
//!
//! The layer keeps one connection per origin, opens again one the server
//! closed idle, and follows no redirect itself: a 3xx comes back to the
//! coroutine, and a redirect the coroutine may follow is decided as the
//! coroutine proposes.
//!
//! Each backend hands the host the context its client trait reads (the
//! credential, the session, the base URL) and implements that trait over
//! [`HttpHost::pump`], so its calls stay method calls.

use std::{
    future::Future,
    pin::{Pin, pin},
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use io_free::{
    buffer::{ReadBufferNone, ReadBuffers},
    io::Io,
    net::Net as NetVocab,
    pump::{Pump, PumpState},
};
use io_http::{
    coroutine::Http, layer::HttpLayer, rfc9112::read_headers::HTTP_DEFAULT_MAX_HEADERS_LEN,
};
use pimalaya_stream::{proxy::Proxy, tls::Tls};

#[cfg(all(test, api))]
use crate::http_script::Script;
use crate::net::{Net, NetSilent};

/// The size the read buffers start at, in octets.
const READ_BUFFER_SIZE: usize = 16 * 1024;

/// The size a read buffer may grow to, in octets: past the largest head.
const READ_BUFFER_LIMIT: usize = 16 * HTTP_DEFAULT_MAX_HEADERS_LEN;

/// The network vocabulary token the layer runs with.
const NET: Io<NetVocab> = Io::new();

/// The HTTP connections of one session, beside the `context` its client
/// trait reads.
pub struct HttpHost<C> {
    net: HttpNet,
    buffers: ReadBuffers,
    layer: HttpLayer,
    /// What the backend's client trait reads: its credential, its session
    /// or its base URL.
    pub context: C,
}

/// What answers the network requests of the layer.
enum HttpNet {
    /// carillon's network, over real sockets.
    Net(Net),
    /// A script answering canned responses, for the tests.
    #[cfg(all(test, api))]
    Script(Script),
}

impl<C> HttpHost<C> {
    /// A host opening its connections with `tls` and `proxy`, offering
    /// `alpn` over TLS, a read waiting `silence` at most.
    ///
    /// Nothing is sent yet.
    pub fn new(
        tls: Tls,
        proxy: Proxy,
        alpn: Vec<String>,
        shutdown: Arc<AtomicBool>,
        silence: Option<Duration>,
        context: C,
    ) -> Self {
        let mut layer = HttpLayer::default();
        layer.alpn = alpn;

        Self {
            net: HttpNet::Net(Net::new(tls, proxy, shutdown, silence)),
            buffers: ReadBuffers::new(READ_BUFFER_SIZE, READ_BUFFER_LIMIT),
            layer,
            context,
        }
    }

    /// A host whose network is `script`, its idle connections reused
    /// unchecked so that each read takes the next canned response.
    #[cfg(all(test, api))]
    pub fn scripted(script: Script, context: C) -> Self {
        let mut layer = HttpLayer::default();
        layer.probe = false;

        Self {
            net: HttpNet::Script(script),
            buffers: ReadBuffers::new(READ_BUFFER_SIZE, READ_BUFFER_LIMIT),
            layer,
            context,
        }
    }

    /// Lets a read asking no deadline wait `silence` at most from now on,
    /// for ever when `None`.
    #[cfg(feature = "jmap")]
    pub fn set_silence(&mut self, silence: Option<Duration>) {
        match &mut self.net {
            HttpNet::Net(net) => net.set_silence(silence),
            #[cfg(all(test, api))]
            HttpNet::Script(_) => (),
        }
    }

    /// The silence a read of the last run failed on, if one did.
    pub fn silent(&self) -> Option<NetSilent> {
        match &self.net {
            HttpNet::Net(net) => net.silent(),
            #[cfg(all(test, api))]
            HttpNet::Script(_) => None,
        }
    }

    /// Runs a coroutine over [`Http`] to completion, each request
    /// answered by the layer over the network.
    ///
    /// The coroutine comes behind a trait object, so this loop compiles
    /// once per output type, not once per method.
    pub fn pump<O>(&mut self, coroutine: Pin<&mut dyn Future<Output = O>>) -> O {
        let Self {
            net,
            buffers,
            layer,
            ..
        } = self;
        net.forget_silence();
        let mut pump = Pump::<Http, _, _>::new(coroutine, ReadBufferNone::default());

        loop {
            match pump.resume() {
                PumpState::Yielded { request, answer } => {
                    let reply = pin!(layer.answer(NET, request));
                    answer.reply(net.pump(buffers, reply));
                }
                PumpState::Complete(output) => break output,
            }
        }
    }
}

impl HttpNet {
    /// Forgets the silence a read failed on, before a new run.
    fn forget_silence(&mut self) {
        match self {
            Self::Net(net) => net.forget_silence(),
            #[cfg(all(test, api))]
            Self::Script(_) => (),
        }
    }

    /// Runs a coroutine over the network requests to completion.
    fn pump<O>(
        &mut self,
        buffers: &mut ReadBuffers,
        coroutine: Pin<&mut dyn Future<Output = O>>,
    ) -> O {
        let mut pump = Pump::<NetVocab, _, _>::new(coroutine, buffers);

        loop {
            let (request, answer) = match pump.resume() {
                PumpState::Yielded { request, answer } => (request, answer),
                PumpState::Complete(output) => break output,
            };

            match self {
                Self::Net(net) => net.answer(request, answer),
                #[cfg(all(test, api))]
                Self::Script(script) => script.answer(request, answer),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        pin::pin,
        sync::{Arc, Mutex, atomic::AtomicBool},
        thread,
    };

    use io_free::io::Io;
    use io_http::{
        coroutine::{Http, HttpSendParams, http_send},
        rfc9110::request::HttpRequest,
    };
    use pimalaya_stream::{proxy::Proxy, tls::Tls};
    use url::Url;

    use crate::http::HttpHost;

    /// A server answering the first request of one connection with
    /// `response`, keeping its request line.
    fn serve(response: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = seen.clone();

        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            kept.lock().unwrap().push(line.trim_end().to_string());

            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }

            stream.write_all(response.as_bytes()).unwrap();
        });

        (format!("http://{addr}"), seen)
    }

    fn host() -> HttpHost<()> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let alpn = vec![String::from("http/1.1")];
        HttpHost::new(Tls::default(), Proxy::None, alpn, shutdown, None, ())
    }

    /// Sends `request` through `host`, answering its status.
    fn send(host: &mut HttpHost<()>, request: HttpRequest) -> Result<u16, String> {
        let io = Io::<Http>::new();
        let send = pin!(async move {
            let sent = http_send(io, HttpSendParams::new(request)).await;
            sent.map(|response| *response.status)
        });

        host.pump(send).map_err(|err| err.to_string())
    }

    /// A redirect comes back to the coroutine as its response, the host
    /// following none.
    #[test]
    fn a_redirect_comes_back_unfollowed() {
        let response = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\n\
                        Content-Length: 0\r\n\r\n";
        let (url, seen) = serve(response);
        let mut host = host();

        let url = Url::parse(&format!("{url}/a")).unwrap();
        assert_eq!(Ok(302), send(&mut host, HttpRequest::get(url)));
        assert_eq!(vec![String::from("GET /a HTTP/1.1")], *seen.lock().unwrap());
    }

    /// The silence a request failed on labels that request alone: a
    /// later one failing otherwise is not taken for a silent server.
    #[test]
    fn a_silence_labels_its_own_request_alone() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let _held = listener.accept();
            thread::sleep(std::time::Duration::from_secs(5));
        });

        let shutdown = Arc::new(AtomicBool::new(false));
        let alpn = vec![String::from("http/1.1")];
        let silence = Some(crate::net::SLICE * 2);
        let mut host = HttpHost::new(Tls::default(), Proxy::None, alpn, shutdown, silence, ());

        let silent = Url::parse(&format!("http://{addr}/")).unwrap();
        assert!(send(&mut host, HttpRequest::get(silent)).is_err());
        assert!(host.silent().is_some());

        let refused = Url::parse("http://127.0.0.1:1/").unwrap();
        assert!(send(&mut host, HttpRequest::get(refused)).is_err());
        assert!(host.silent().is_none());
    }
}
