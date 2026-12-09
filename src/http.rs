//! # HTTP host
//!
//! What the JMAP, DAV, Microsoft Graph, Gmail, Google Calendar and Google
//! People backends run their library's commands on: an [`App`] of its own
//! and the session state the library lends each command, which holds
//! io-http's layer (one connection per origin, an idle one the server
//! closed opened again, no redirect followed by itself) and the
//! credential.
//!
//! A host is built per connection from a view of its backend, and a fresh
//! one replaces it with a fresh credential and proxy password, its app
//! closing the old connections as it drops.

use anyhow::Error;

use crate::app::App;

/// The app of one HTTP session, beside the `session` its library's
/// commands are lent.
pub struct HttpHost<S> {
    /// The app the commands run on.
    pub app: App<'static>,
    /// What the commands are lent: the layer, the credential, the session.
    pub session: S,
}

impl<S> HttpHost<S> {
    /// Forgets the silence an earlier request failed on, before the
    /// requests whose failure [`Self::silenced`] labels.
    pub fn forget_silence(&mut self) {
        self.app.modules.net.forget_silence();
    }

    /// `err`, the server's silence named above it when a read of the app
    /// timed out on it.
    pub fn silenced(&self, err: Error) -> Error {
        match self.app.modules.net.silent() {
            Some(silent) => err.context(silent),
            None => err,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
        thread,
        time::Duration,
    };

    use io_http::{client::HttpRun, layer::HttpLayer, rfc9110::request::HttpRequest};
    use url::Url;

    use crate::{
        app::{App, AppView, net::SLICE},
        http::HttpHost,
    };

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

    /// Sends `request` on the host's layer, answering its status, the
    /// failure labelled as the host labels a request's.
    fn send(host: &mut HttpHost<HttpLayer>, request: HttpRequest) -> Result<u16, String> {
        host.forget_silence();
        let HttpHost { app, session } = host;
        let sent = app.http_send(session, request);

        match sent {
            Ok(response) => Ok(*response.status),
            Err(err) => Err(format!("{:#}", host.silenced(err.into()))),
        }
    }

    /// A redirect comes back to the coroutine as its response, the host
    /// following none.
    #[test]
    fn a_redirect_comes_back_unfollowed() {
        let response = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\n\
                        Content-Length: 0\r\n\r\n";
        let (url, seen) = serve(response);
        let view = AppView::default();
        let app = App::from_view(view);
        let mut host = HttpHost {
            app,
            session: HttpLayer::default(),
        };

        let url = Url::parse(&format!("{url}/a")).unwrap();
        assert_eq!(Ok(302), send(&mut host, HttpRequest::get(url)));
        assert_eq!(vec![String::from("GET /a HTTP/1.1")], *seen.lock().unwrap());
    }

    /// The silence a request failed on labels that request alone: a
    /// later one failing otherwise is not taken for a silent server.
    #[test]
    fn a_silence_labels_its_own_request_alone() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let _held = listener.accept();
            thread::sleep(Duration::from_secs(5));
        });

        let view = AppView {
            silence: Some(SLICE * 2),
            ..AppView::default()
        };
        let app = App::from_view(view);
        let mut host = HttpHost {
            app,
            session: HttpLayer::default(),
        };

        let silent = Url::parse(&format!("http://{addr}/")).unwrap();
        let err = send(&mut host, HttpRequest::get(silent)).unwrap_err();
        assert!(err.contains("sent nothing"), "{err}");

        let refused = Url::parse("http://127.0.0.1:1/").unwrap();
        let err = send(&mut host, HttpRequest::get(refused)).unwrap_err();
        assert!(!err.contains("sent nothing"), "{err}");
    }
}
