//! # HTTP script
//!
//! A network answering each request with the next scripted response, for
//! the tests running the vendor API backends through carillon's app and
//! io-http's real layer, without a network.

use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
};

use io_free::{
    buffer::HostBuffers,
    net::{
        Handle, NetClose, NetError, NetRead, NetWrite, NetYield,
        connect::{NetConnect, NetOpen},
        tls::NetTlsUpgrade,
    },
    pump::Answer,
    vocab::Yields,
};

use crate::app::{self, App};

/// The status of an answer that went through.
pub const OK: &str = "200 OK";

/// A network answering each request with the next scripted response,
/// keeping the requests written to it.
pub struct Script {
    responses: VecDeque<Vec<u8>>,
    response: VecDeque<u8>,
    requests: Arc<Mutex<Vec<String>>>,
    answered: bool,
    connects: u32,
}

impl Script {
    /// A network answering `responses` in order, beside the requests
    /// written to it, one string each.
    pub fn new(responses: Vec<Vec<u8>>) -> (Self, Arc<Mutex<Vec<String>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let script = Self {
            responses: responses.into(),
            response: VecDeque::new(),
            requests: requests.clone(),
            answered: true,
            connects: 0,
        };

        (script, requests)
    }

    /// Answers one network request: a connection opens, a write is kept.
    ///
    /// A read takes what is left of the response to the last request, the
    /// end of the stream once none is.
    pub fn answer<V, B>(&mut self, ask: NetYield, mut answer: Answer<'_, V, B>)
    where
        V: Yields<NetRead>
            + Yields<NetWrite>
            + Yields<NetConnect>
            + Yields<NetOpen>
            + Yields<NetTlsUpgrade>
            + Yields<NetClose>,
        B: HostBuffers,
    {
        match ask {
            NetYield::Connect(_) => {
                let handle = Handle(self.connects);
                self.connects += 1;
                answer.reply(<V as Yields<NetConnect>>::reply(Ok(handle)));
            }
            NetYield::TlsUpgrade(_) => {
                answer.reply(<V as Yields<NetTlsUpgrade>>::reply(Ok(())));
            }
            NetYield::Write(params) => {
                let mut requests = self.requests.lock().unwrap();

                if self.answered {
                    requests.push(String::new());
                    self.answered = false;
                }

                let request = requests.last_mut().unwrap();
                request.push_str(&String::from_utf8_lossy(&params.bytes));
                answer.reply(<V as Yields<NetWrite>>::reply(Ok(())));
            }
            NetYield::Close(handle) => {
                answer.buffers().remove(handle);
                answer.reply(<V as Yields<NetClose>>::reply(Ok(())));
            }
            NetYield::Read(params) => {
                let handle = params.handle;

                if !self.answered {
                    let response = self.responses.pop_front();
                    let response = response.unwrap_or_else(|| json(OK, ""));
                    self.response = response.into();
                    self.answered = true;
                }

                loop {
                    let spare = answer.spare(handle).expect("read buffer full");
                    let n = spare.len().min(self.response.len());

                    for (byte, read) in spare.iter_mut().zip(self.response.drain(..n)) {
                        *byte = read;
                    }

                    if self.response.is_empty() {
                        answer.filled(handle, n);
                        break;
                    }

                    answer.buffers().filled(handle, n);
                }
            }
            _ => {
                let err = io::Error::new(io::ErrorKind::Unsupported, "not scripted");
                answer.fail::<NetOpen>(NetError::failed(err));
            }
        }
    }
}

/// An app whose network answers each request with the next of `answers`,
/// a status and a JSON body, then [`OK`] with an empty body, beside the
/// requests written to it, one string each.
///
/// Its HTTP layer must not probe an idle connection, so that each read
/// takes the next canned response.
pub fn app(answers: &[(&str, &str)]) -> (App<'static>, Arc<Mutex<Vec<String>>>) {
    let responses = answers
        .iter()
        .map(|(status, body)| json(status, body))
        .collect();

    let (script, requests) = Script::new(responses);
    let mut app = app::boot();
    app.modules.net.script(script);

    (app, requests)
}

/// A response of `status` carrying the JSON `body`.
fn json(status: &str, body: &str) -> Vec<u8> {
    let len = body.len();
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json");
    format!("{head}\r\nContent-Length: {len}\r\n\r\n{body}").into_bytes()
}
