//! A loopback HTTP `CONNECT` proxy that terminates TLS itself and answers
//! canned responses, so a binary reaching an API on a fixed origin (Graph,
//! Gmail, Calendar, People) runs offline, through `proxy.url` and
//! `tls.cert`.
//!
//! Usage: `responder ADDR CA_PEM ROUTES LOG`
//!
//! - ADDR: the address to listen on, `127.0.0.1:18582`.
//! - CA_PEM: where the CA certificate the binary must trust is written.
//! - ROUTES: a JSON array of routes, tried in order. A route holds `host`,
//!   `method`, `target` (the request target, path and query), `prefix`
//!   (whether `target` is a prefix, false by default), `status`, and either
//!   `body` (JSON) or `text`. A target ending in a bare `?` matches as
//!   without it. A request no route matches is answered 404.
//! - LOG: a JSON line per request is appended there: host, method,
//!   target, the `content-type` and `authorization` headers, and the body.

use std::{
    env,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use serde_json::{Value, json};

/// The names the leaf certificate carries.
const NAMES: [&str; 5] = [
    "graph.microsoft.com",
    "gmail.googleapis.com",
    "www.googleapis.com",
    "people.googleapis.com",
    "localhost",
];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let [addr, ca_pem, routes, log] = args.as_slice() else {
        panic!("usage: responder ADDR CA_PEM ROUTES LOG");
    };

    let routes: Value = serde_json::from_str(&fs::read_to_string(routes).unwrap()).unwrap();
    let routes = Arc::new(routes.as_array().unwrap().clone());
    let log = Arc::new(Mutex::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap(),
    ));

    let config = Arc::new(tls_config(ca_pem));
    let listener = TcpListener::bind(addr).unwrap();
    println!("listening on {addr}");

    for stream in listener.incoming() {
        let stream = stream.unwrap();
        let config = config.clone();
        let routes = routes.clone();
        let log = log.clone();
        thread::spawn(move || {
            let _ = serve(stream, config, &routes, &log);
        });
    }
}

/// Generates a CA, writes it to `ca_pem`, and builds the server
/// configuration presenting a leaf it signed.
fn tls_config(ca_pem: &str) -> ServerConfig {
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name
        .push(DnType::CommonName, "carillon oracle CA");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    fs::write(ca_pem, ca_cert.pem()).unwrap();
    let issuer = Issuer::new(ca, ca_key);

    let names: Vec<String> = NAMES.iter().map(|name| name.to_string()).collect();
    let mut leaf = CertificateParams::new(names).unwrap();
    leaf.distinguished_name
        .push(DnType::CommonName, "carillon oracle");
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();

    let chain = vec![leaf_cert.der().clone(), CertificateDer::from(ca_cert.der().to_vec())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config
}

/// Answers the `CONNECT` of one client, then its requests inside the
/// tunnel until it closes.
fn serve(
    stream: TcpStream,
    config: Arc<ServerConfig>,
    routes: &[Value],
    log: &Mutex<fs::File>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let host = line
        .split_whitespace()
        .nth(1)
        .and_then(|target| target.rsplit_once(':'))
        .map(|(host, _)| host.to_string())
        .unwrap_or_default();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
    }

    let mut plain = stream;
    plain.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;

    let conn = ServerConnection::new(config).map_err(std::io::Error::other)?;
    let tls = StreamOwned::new(conn, plain);
    let mut tls = BufReader::new(tls);

    while let Some(request) = read_request(&mut tls)? {
        let (method, target, headers, body) = request;
        let entry = json!({
            "host": host,
            "method": method,
            "target": target,
            "content-type": header(&headers, "content-type"),
            "authorization": header(&headers, "authorization"),
            "body": String::from_utf8_lossy(&body),
        });
        writeln!(log.lock().unwrap(), "{entry}")?;

        let (status, content) = answer(routes, &host, &method, &target);
        let reason = if status < 300 { "OK" } else { "Oracle" };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
            content.len()
        );
        let out = tls.get_mut();
        out.write_all(head.as_bytes())?;
        out.write_all(&content)?;
        out.flush()?;

        if header(&headers, "connection").eq_ignore_ascii_case("close") {
            break;
        }
    }

    Ok(())
}

/// A request's method, target, headers and body, `None` at the end of the
/// stream.
type Request = (String, String, Vec<(String, String)>, Vec<u8>);

fn read_request(reader: &mut impl BufRead) -> std::io::Result<Option<Request>> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }

    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();

    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }

    let mut body = Vec::new();
    if header(&headers, "transfer-encoding").eq_ignore_ascii_case("chunked") {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size)?;
            let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
            let mut chunk = vec![0; size + 2];
            reader.read_exact(&mut chunk)?;
            if size == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..size]);
        }
    } else if let Ok(len) = header(&headers, "content-length").parse::<usize>() {
        body.resize(len, 0);
        reader.read_exact(&mut body)?;
    }

    Ok(Some((method, target, headers, body)))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or_default()
}

/// The status and body of the first route matching the request, a 404 in
/// the provider's error shape otherwise.
fn answer(routes: &[Value], host: &str, method: &str, target: &str) -> (u64, Vec<u8>) {
    let target = target.strip_suffix('?').unwrap_or(target);

    for route in routes {
        if route["host"].as_str() != Some(host) || route["method"].as_str() != Some(method) {
            continue;
        }
        let want = route["target"].as_str().unwrap_or_default();
        let hit = match route["prefix"].as_bool().unwrap_or(false) {
            true => target.starts_with(want),
            false => target == want,
        };
        if !hit {
            continue;
        }
        let status = route["status"].as_u64().unwrap_or(200);
        let content = match route.get("text") {
            Some(text) => text.as_str().unwrap_or_default().as_bytes().to_vec(),
            None => serde_json::to_vec(&route["body"]).unwrap(),
        };
        return (status, content);
    }

    let body = match host {
        "people.googleapis.com" => json!({
            "error": {"code": 404, "message": "oracle: no route", "status": "NOT_FOUND"}
        }),
        _ => json!({
            "error": {"code": "ErrorItemNotFound", "message": "oracle: no route"}
        }),
    };
    (404, serde_json::to_vec(&body).unwrap())
}
