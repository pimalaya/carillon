//! # Oracle
//!
//! The binary named by `CARILLON_ORACLE_BIN` (the one built here when
//! unset) run through one fixed list of commands, each command's stdout
//! lines, exit code and hook file written under `CARILLON_ORACLE_OUT`, so
//! that two binaries are compared with `diff -r`. Ignored: run it with
//! `cargo test --test oracle -- --ignored --test-threads 1`.
//!
//! The servers are loopback listeners scripted by request count, never by
//! time: the Nth IDLE, `Email/changes` or listing carries the change. What
//! a run cannot fix is normalized: ports, the scratch home, and the text of
//! an error and its sources, of which presence alone is kept beside the
//! code.

#![cfg(unix)]

use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use tempfile::TempDir;

/// How long a line may take to come.
const PATIENCE: Duration = Duration::from_secs(30);

/// The binary under test.
fn bin() -> PathBuf {
    match env::var_os("CARILLON_ORACLE_BIN") {
        Some(bin) => PathBuf::from(bin),
        None => PathBuf::from(env!("CARGO_BIN_EXE_carillon")),
    }
}

/// Where the records go.
fn out() -> PathBuf {
    let out = env::var_os("CARILLON_ORACLE_OUT").expect("CARILLON_ORACLE_OUT is set");
    let out = PathBuf::from(out);
    fs::create_dir_all(&out).unwrap();
    out
}

/// A scratch home holding a configuration.
struct Home {
    dir: TempDir,
}

impl Home {
    fn new(toml: &str) -> Self {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("config.toml"), toml).unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn command(&self, args: &[&str]) -> Command {
        let config = self.path().join("config.toml");
        let mut command = Command::new(bin());
        command
            .arg("-c")
            .arg(config)
            .args(args)
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path())
            .env_remove("XDG_CONFIG_DIRS")
            .env_remove("RUST_LOG")
            .env_remove("all_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("https_proxy")
            .env_remove("HTTPS_PROXY")
            .stdin(Stdio::null());
        command
    }

    /// The hook file a hook appended to, normalized, empty when none.
    fn hooks(&self) -> Vec<String> {
        let hooks = fs::read_to_string(self.path().join("hooks")).unwrap_or_default();
        hooks.lines().map(|line| self.text(line)).collect()
    }

    /// `line` with its ports and the home replaced.
    fn text(&self, line: &str) -> String {
        let home = self.path().display().to_string();
        ports(&line.replace(&home, "<HOME>"))
    }

    /// `line` normalized: a JSON line with its error texts reduced to
    /// their presence, any other line as text.
    fn line(&self, line: &str) -> String {
        match serde_json::from_str::<Value>(line) {
            Ok(value) => self.text(&normalize(value).to_string()),
            Err(_) => self.text(line),
        }
    }
}

/// `text` with every loopback port replaced.
fn ports(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;

    while let Some(at) = rest.find("127.0.0.1:") {
        let (head, tail) = rest.split_at(at + "127.0.0.1:".len());
        out.push_str(head);
        let digits = tail.chars().take_while(char::is_ascii_digit).count();
        out.push_str(if digits > 0 { "PORT" } else { "" });
        rest = &tail[digits..];
    }

    out.push_str(rest);
    out
}

/// `value` with each `error` replaced by its presence and each `sources`
/// by whether it holds any.
fn normalize(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| match (key.as_str(), value) {
                    ("error", Value::String(_)) => (key, json!("<error>")),
                    ("sources", Value::Array(sources)) => {
                        let some = !sources.is_empty();
                        (key, json!(if some { "<sources>" } else { "<none>" }))
                    }
                    (_, value) => (key, normalize(value)),
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.into_iter().map(normalize).collect()),
        value => value,
    }
}

/// Writes the record `name`.
fn record(name: &str, lines: Vec<String>, code: Option<i32>, hooks: Vec<String>) {
    let mut text = lines.join("\n");
    text.push_str(&format!("\nexit: {code:?}\n"));

    if !hooks.is_empty() {
        text.push_str("hooks:\n");
        text.push_str(&hooks.join("\n"));
        text.push('\n');
    }

    fs::write(out().join(name), text).unwrap();
}

/// Runs a command to its end and records its stdout and exit code.
fn run(name: &str, home: &Home, args: &[&str]) {
    let output = home.command(args).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = stdout.lines().map(|line| home.line(line)).collect();
    record(name, lines, output.status.code(), Vec::new());
}

/// A watch running in the background, its stdout read line by line.
struct Watch<'a> {
    home: &'a Home,
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl<'a> Watch<'a> {
    fn start(home: &'a Home, args: &[&str]) -> Self {
        let mut child = home
            .command(args)
            .arg("watch")
            .stdout(Stdio::piped())
            .stderr(fs::File::create(home.path().join("stderr")).unwrap())
            .spawn()
            .unwrap();

        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });

        Self {
            home,
            child,
            lines,
            seen: Vec::new(),
        }
    }

    /// Waits for `n` more lines, recording them.
    fn take(&mut self, n: usize) {
        for _ in 0..n {
            match self.lines.recv_timeout(PATIENCE) {
                Ok(line) => self.seen.push(self.home.line(&line)),
                Err(_) => {
                    self.seen.push(String::from("<timeout>"));
                    return;
                }
            }
        }
    }

    /// Sends SIGINT, then records every line left and the exit code.
    fn stop(mut self, name: &str) {
        thread::sleep(Duration::from_millis(300));
        let pid = self.child.id().to_string();
        Command::new("kill").args(["-INT", &pid]).status().unwrap();

        let status = self.child.wait().unwrap();
        let rest: Vec<String> = self.lines.iter().collect();
        let home = self.home;
        self.seen.extend(rest.iter().map(|line| home.line(line)));
        record(name, self.seen, status.code(), home.hooks());
    }
}

/// The hook command appending its variables to the home's hook file.
fn hook(vars: &str) -> String {
    format!("[\"sh\", \"-c\", 'echo \"{vars}\" >> \"$HOME/hooks\"']")
}

/// A port nothing listens on.
fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// What a scripted IMAP server serves: the mailbox's generations, the UIDs
/// and flags each holds, and what each IDLE does.
struct ImapScript {
    /// The generations of the mailbox, each a list of UIDs and flags.
    generations: Vec<Vec<(u32, &'static str)>>,
    /// The generation the mailbox stands at.
    at: usize,
    /// What the Nth IDLE does, holding when past the list.
    idles: Vec<Idle>,
    /// How many IDLEs were asked.
    idled: usize,
    /// How many whole-mailbox fetches were asked.
    fetched: usize,
    /// The fetch past which a polled mailbox moves to its next
    /// generation, every one when 0.
    poll_every: usize,
    /// The refusal every EXAMINE is answered with, none when `None`.
    refuse: Option<&'static str>,
}

/// What one IDLE does.
#[derive(Clone, Copy)]
enum Idle {
    /// Moves the mailbox to its next generation and says so.
    Change,
    /// Moves the mailbox to its next generation and closes the
    /// connection.
    Drop,
}

/// Starts an IMAP server answering every connection from `script`.
fn imap_serve(script: ImapScript) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let script = Arc::new(Mutex::new(script));

    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let script = script.clone();
            thread::spawn(move || imap_session(stream, &script));
        }
    });

    addr
}

fn imap_session(mut stream: TcpStream, script: &Mutex<ImapScript>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let greeting = b"* PREAUTH [CAPABILITY IMAP4rev1 IDLE] ready\r\n";
    if stream.write_all(greeting).is_err() {
        return;
    }

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }

        let mut words = line.split_whitespace();
        let tag = words.next().unwrap_or_default().to_string();
        let verb = words.next().unwrap_or_default().to_ascii_uppercase();
        let rest: Vec<String> = words.map(str::to_ascii_uppercase).collect();
        let mut script = script.lock().unwrap();

        let data = match verb.as_str() {
            "EXAMINE" | "SELECT" => match script.refuse {
                Some(code) => {
                    let answer = format!("{tag} NO [{code}] refused\r\n");
                    let _ = stream.write_all(answer.as_bytes());
                    continue;
                }
                None => {
                    let exists = script.generations[script.at].len();
                    format!("* {exists} EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n")
                }
            },
            "UID" if rest.iter().any(|word| word.contains("ENVELOPE")) => {
                let uid = rest.get(1).cloned().unwrap_or_default();
                format!(
                    "* 1 FETCH (UID {uid} ENVELOPE (\"Mon, 1 Dec 2026 09:00:00 +0000\" \
                     \"Hello\" ((\"Alice\" NIL \"alice\" \"example.org\")) NIL NIL \
                     ((\"Bob\" NIL \"bob\" \"example.org\")) NIL NIL NIL NIL))\r\n"
                )
            }
            "UID" => {
                script.fetched += 1;
                let every = script.poll_every;
                if every > 0
                    && script.fetched > 1
                    && (script.fetched - 1).is_multiple_of(every)
                    && script.at + 1 < script.generations.len()
                {
                    script.at += 1;
                }

                script.generations[script.at]
                    .iter()
                    .enumerate()
                    .map(|(seq, (uid, flags))| {
                        format!("* {} FETCH (UID {uid} FLAGS ({flags}))\r\n", seq + 1)
                    })
                    .collect()
            }
            "IDLE" => {
                let idle = script.idles.get(script.idled).copied();
                script.idled += 1;

                if stream.write_all(b"+ idling\r\n").is_err() {
                    return;
                }

                match idle {
                    Some(Idle::Drop) => {
                        script.at = (script.at + 1).min(script.generations.len() - 1);
                        return;
                    }
                    Some(Idle::Change) => {
                        script.at = (script.at + 1).min(script.generations.len() - 1);
                        let exists = script.generations[script.at].len();
                        let _ = stream.write_all(format!("* {exists} EXISTS\r\n").as_bytes());
                    }
                    None => (),
                }

                drop(script);
                let mut done = String::new();
                if reader.read_line(&mut done).unwrap_or(0) == 0 {
                    return;
                }
                String::new()
            }
            "LOGOUT" => {
                let _ = stream.write_all(format!("* BYE\r\n{tag} OK bye\r\n").as_bytes());
                return;
            }
            _ => String::new(),
        };

        let answer = format!("{data}{tag} OK done\r\n");
        if stream.write_all(answer.as_bytes()).is_err() {
            return;
        }
    }
}

/// What a scripted JMAP server serves.
#[derive(Default)]
struct JmapScript {
    /// How many messages the inbox holds, `e1` to `e<held>`.
    held: u64,
    /// The `Email/changes` call past which a message arrives, none when 0.
    arrive_at: u64,
    /// How many `Email/changes` calls were answered.
    changes: u64,
    /// Whether the event stream pushes a new state once.
    push: bool,
    /// The status every request is answered with, 200 when 0.
    refuse: u16,
}

/// Starts a JMAP server answering from `script`.
fn jmap_serve(script: JmapScript) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let script = Arc::new(Mutex::new(script));

    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let script = script.clone();
            thread::spawn(move || jmap_session(stream, &script, addr));
        }
    });

    addr
}

/// Reads one HTTP request: its method, path and body.
fn http_request(reader: &mut BufReader<TcpStream>) -> Option<(String, String, Vec<u8>)> {
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return None;
    }

    let mut words = line.split_whitespace();
    let method = words.next().unwrap_or_default().to_string();
    let path = words.next().unwrap_or_default().to_string();
    let mut len = 0;

    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            len = value.trim().parse().unwrap_or(0);
        }
    }

    let mut body = vec![0; len];
    reader.read_exact(&mut body).ok()?;
    Some((method, path, body))
}

/// Writes one HTTP response.
fn http_response(stream: &mut TcpStream, status: &str, kind: &str, body: &str) -> bool {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).is_ok() && stream.write_all(body.as_bytes()).is_ok()
}

fn jmap_session(mut stream: TcpStream, script: &Mutex<JmapScript>, addr: SocketAddr) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());

    while let Some((_, path, body)) = http_request(&mut reader) {
        let mut script = script.lock().unwrap();

        if script.refuse > 0 {
            let status = format!("{} Refused", script.refuse);
            http_response(&mut stream, &status, "text/plain", "");
            continue;
        }

        if path.starts_with("/es") {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                        Transfer-Encoding: chunked\r\n\r\n";
            let mut chunk = String::from(head);

            if script.push {
                script.push = false;
                script.held += 1;
                let frame = format!(
                    "event: state\ndata: {{\"@type\":\"StateChange\",\
                     \"changed\":{{\"A1\":{{\"Email\":\"s{}\"}}}}}}\n\n",
                    script.held
                );
                chunk.push_str(&format!("{:x}\r\n{frame}\r\n", frame.len()));
            }

            drop(script);
            if stream.write_all(chunk.as_bytes()).is_err() {
                return;
            }
            let _ = reader.read_line(&mut String::new());
            return;
        }

        let json = if body.is_empty() {
            jmap_session_document(addr)
        } else {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let mut ids = Value::Null;
            let mut responses = Vec::new();

            for call in request["methodCalls"].as_array().unwrap() {
                let name = call[0].as_str().unwrap();
                let args = script.call(name, &call[1], &mut ids);
                responses.push(json!([name, args, call[2]]));
            }

            json!({ "methodResponses": responses, "sessionState": "sess1" })
        };

        drop(script);
        if !http_response(&mut stream, "200 OK", "application/json", &json.to_string()) {
            return;
        }
    }
}

impl JmapScript {
    fn call(&mut self, name: &str, args: &Value, ids: &mut Value) -> Value {
        let state = format!("s{}", self.held);

        match name {
            "Mailbox/get" => json!({
                "accountId": "A1", "state": "m1", "notFound": [],
                "list": [{ "id": "mb1", "name": "Inbox", "role": "inbox" }],
            }),
            "Email/query" => {
                *ids = (1..=self.held).map(|i| format!("e{i}")).collect();
                json!({
                    "accountId": "A1", "queryState": "q", "canCalculateChanges": false,
                    "position": 0, "total": self.held, "ids": ids,
                })
            }
            "Email/get" => {
                let wanted = match args.get("#ids") {
                    Some(_) => ids.clone(),
                    None => args["ids"].clone(),
                };
                let list: Vec<_> = wanted
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| {
                        json!({
                            "id": id, "mailboxIds": { "mb1": true }, "keywords": {},
                            "subject": "Hello", "receivedAt": "2026-12-01T09:00:00Z",
                            "from": [{ "name": "Alice", "email": "alice@example.org" }],
                            "to": [{ "name": "Bob", "email": "bob@example.org" }],
                        })
                    })
                    .collect();

                json!({ "accountId": "A1", "state": state, "list": list, "notFound": [] })
            }
            "Email/changes" => {
                self.changes += 1;
                if self.arrive_at > 0 && self.changes == self.arrive_at {
                    self.held += 1;
                }

                let since: u64 = args["sinceState"].as_str().unwrap()[1..].parse().unwrap();
                let created: Vec<_> = (since + 1..=self.held).map(|i| format!("e{i}")).collect();

                json!({
                    "accountId": "A1", "oldState": format!("s{since}"),
                    "newState": format!("s{}", self.held), "hasMoreChanges": false,
                    "created": created, "updated": [], "destroyed": [],
                })
            }
            _ => json!({ "type": "unknownMethod" }),
        }
    }
}

fn jmap_session_document(addr: SocketAddr) -> Value {
    json!({
        "username": "u",
        "state": "sess1",
        "apiUrl": format!("http://{addr}/api"),
        "downloadUrl": format!("http://{addr}/dl/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
        "uploadUrl": format!("http://{addr}/ul/{{accountId}}"),
        "eventSourceUrl": format!("http://{addr}/es?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "capabilities": {
            "urn:ietf:params:jmap:core": {
                "maxSizeUpload": 1, "maxConcurrentUpload": 1,
                "maxSizeRequest": 1, "maxConcurrentRequests": 1,
                "maxCallsInRequest": 16, "maxObjectsInGet": 500,
                "maxObjectsInSet": 500, "collationAlgorithms": [],
            },
            "urn:ietf:params:jmap:mail": {},
        },
        "accounts": {
            "A1": {
                "name": "u", "isPersonal": true, "isReadOnly": false,
                "accountCapabilities": { "urn:ietf:params:jmap:mail": {} },
            },
        },
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A1" },
    })
}

/// What a scripted DAV server serves: the members of one collection at
/// each listing, as href and etag.
struct DavScript {
    /// The collection's path.
    path: &'static str,
    /// The members at each listing, the last one kept past the list.
    listings: Vec<Vec<(&'static str, &'static str)>>,
    /// How many listings were answered.
    listed: usize,
    /// The status every request is answered with, none when 0.
    refuse: u16,
}

/// Starts a DAV server answering from `script`, with no `sync-collection`,
/// so the collection is listed at every poll.
fn dav_serve(script: DavScript) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let script = Arc::new(Mutex::new(script));

    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let script = script.clone();
            thread::spawn(move || dav_session(stream, &script));
        }
    });

    addr
}

fn dav_session(mut stream: TcpStream, script: &Mutex<DavScript>) {
    const OPEN: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:card="urn:ietf:params:xml:ns:carddav">"#;
    const CLOSE: &str = "</d:multistatus>";

    let one = |href: &str, prop: &str| {
        format!(
            "{OPEN}<d:response><d:href>{href}</d:href><d:propstat><d:prop>{prop}</d:prop>\
             <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>{CLOSE}"
        )
    };
    let mut reader = BufReader::new(stream.try_clone().unwrap());

    while let Some((method, path, body)) = http_request(&mut reader) {
        let body = String::from_utf8_lossy(&body);
        let mut script = script.lock().unwrap();

        if script.refuse > 0 {
            let status = format!("{} Refused", script.refuse);
            http_response(&mut stream, &status, "text/plain", "");
            continue;
        }

        let (status, xml) = match method.as_str() {
            "REPORT" => ("501 Not Implemented", String::new()),
            "PROPFIND" if body.contains("current-user-principal") => (
                "207 Multi-Status",
                one(
                    &path,
                    "<d:current-user-principal><d:href>/principals/alice/</d:href>\
                     </d:current-user-principal>",
                ),
            ),
            "PROPFIND" if body.contains("calendar-home-set") => (
                "207 Multi-Status",
                one(
                    &path,
                    "<c:calendar-home-set><d:href>/cal/alice/</d:href></c:calendar-home-set>",
                ),
            ),
            "PROPFIND" if body.contains("addressbook-home-set") => (
                "207 Multi-Status",
                one(
                    &path,
                    "<card:addressbook-home-set><d:href>/book/alice/</d:href>\
                     </card:addressbook-home-set>",
                ),
            ),
            "PROPFIND" if body.contains("supported-calendar-component-set") => (
                "207 Multi-Status",
                one(
                    &path,
                    r#"<c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>"#,
                ),
            ),
            "PROPFIND" if path.trim_end_matches('/') == script.path => {
                let at = script.listed.min(script.listings.len() - 1);
                script.listed += 1;
                let mut xml = String::from(OPEN);
                xml.push_str(&format!(
                    "<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:getetag/>\
                     </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                ));
                for (href, etag) in &script.listings[at] {
                    xml.push_str(&format!(
                        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>\
                         <d:getetag>\"{etag}\"</d:getetag></d:prop>\
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                    ));
                }
                xml.push_str(CLOSE);
                ("207 Multi-Status", xml)
            }
            _ => ("404 Not Found", String::new()),
        };

        drop(script);
        if !http_response(&mut stream, status, "application/xml; charset=utf-8", &xml) {
            return;
        }
    }
}

/// A Maildir root holding its three directories.
fn maildir(home: &Home) -> PathBuf {
    let root = home.path().join("mail");
    for dir in ["cur", "new", "tmp"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    root
}

#[test]
#[ignore = "an oracle run, comparing two binaries"]
fn oracle() {
    cli();
    accounts();
    maildir_watch();
    imap_idle();
    imap_poll();
    imap_refused();
    imap_checks();
    jmap_poll();
    jmap_push();
    jmap_refused();
    dav_watch("caldav", "calendar", "/cal/alice/work");
    dav_watch("carddav", "addressbook", "/book/alice/default");
    dav_checks();
    vendors();
}

/// The help tree, the schemas and the refused command lines.
fn cli() {
    let home = Home::new("[accounts.a]\nmaildir.root = \"/nowhere\"\n");

    for (name, args) in [
        ("help", vec!["--help"]),
        ("help-watch", vec!["watch", "--help"]),
        ("help-account", vec!["account", "--help"]),
        ("help-account-list", vec!["account", "list", "--help"]),
        ("help-account-check", vec!["account", "check", "--help"]),
        ("help-json-schema", vec!["json-schema", "--help"]),
        ("schema-watch", vec!["json-schema", "carillon-watch"]),
        (
            "schema-watch-events",
            vec!["json-schema", "carillon-watch.events"],
        ),
        (
            "schema-account-check",
            vec!["json-schema", "carillon-account-check"],
        ),
        (
            "schema-account-list",
            vec!["json-schema", "carillon-account-list"],
        ),
        ("usage-unknown", vec!["--json", "nope"]),
        ("usage-flag", vec!["--json", "watch", "--nope"]),
        ("usage-backend", vec!["--json", "-b", "nope", "watch"]),
    ] {
        run(&format!("cli-{name}"), &home, &args);
    }
}

/// `account list` over every backend.
fn accounts() {
    let toml = "[accounts.a]\ndefault = true\n\
         imap.server = \"imap://127.0.0.1:1\"\nimap.mailbox = \"INBOX\"\n\
         jmap.server = \"http://127.0.0.1:1/session\"\njmap.mailbox = \"INBOX\"\n\
         jmap.auth.bearer.token.raw = \"t\"\n\
         maildir.root = \"/nowhere\"\n\
         caldav.server = \"http://127.0.0.1:1\"\ncaldav.calendar = \"work\"\n\
         carddav.server = \"http://127.0.0.1:1\"\ncarddav.addressbook = \"default\"\n\
         [accounts.b]\nmaildir.root = \"/nowhere\"\n";
    let home = Home::new(toml);
    run("account-list", &home, &["--json", "account", "list"]);
    run("account-list-text", &home, &["account", "list"]);
}

/// A Maildir watch over an arrival, a flag and a removal.
fn maildir_watch() {
    let home = Home::new("");
    let root = maildir(&home);
    let toml = format!(
        "[accounts.a]\nmaildir.mailbox = \".\"\nmaildir.root = {:?}\n\
         maildir.watch.poll.interval = 1\n\
         maildir.hooks.on-message-add.command = {}\n",
        root.display().to_string(),
        hook("added $id"),
    );
    fs::write(home.path().join("config.toml"), toml).unwrap();

    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(1);
    thread::sleep(Duration::from_secs(2));
    fs::write(
        root.join("new/1700000000.1.oracle"),
        "Subject: hi\r\n\r\nhi\r\n",
    )
    .unwrap();
    watch.take(1);
    fs::rename(
        root.join("new/1700000000.1.oracle"),
        root.join("cur/1700000000.1.oracle:2,S"),
    )
    .unwrap();
    watch.take(1);
    fs::remove_file(root.join("cur/1700000000.1.oracle:2,S")).unwrap();
    watch.take(1);
    watch.stop("maildir-watch");
}

/// An IMAP account on `addr`, with `extra` lines.
fn imap_toml(addr: SocketAddr, extra: &str) -> String {
    format!("[accounts.a]\nimap.server = \"imap://{addr}\"\nimap.mailbox = \"INBOX\"\n{extra}")
}

/// An IMAP watch holding IDLE: an arrival and a flag pushed, the
/// connection dropped and reopened, a removal reported on resume, the
/// arrival's envelope read by its hook.
fn imap_idle() {
    let addr = imap_serve(ImapScript {
        generations: vec![vec![(1, "")], vec![(1, "\\Seen"), (2, "")], vec![(2, "")]],
        at: 0,
        idles: vec![Idle::Change, Idle::Drop],
        idled: 0,
        fetched: 0,
        poll_every: 0,
        refuse: None,
    });
    let extra = format!(
        "imap.hooks.on-message-add.command = {}\n",
        hook("added $id $subject $sender")
    );
    let home = Home::new(&imap_toml(addr, &extra));

    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(6);
    watch.stop("imap-idle");

    let home = Home::new(&imap_toml(addr, ""));
    let watch = Watch::start(&home, &[]);
    watch.stop("imap-idle-text-stopped-at-once");
}

/// An IMAP watch polling, the mailbox moving at its second re-read.
fn imap_poll() {
    let addr = imap_serve(ImapScript {
        generations: vec![vec![(1, "")], vec![(1, ""), (2, "\\Flagged")]],
        at: 0,
        idles: Vec::new(),
        idled: 0,
        fetched: 0,
        poll_every: 2,
        refuse: None,
    });
    let home = Home::new(&imap_toml(addr, "imap.watch.poll.interval = 1\n"));

    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(2);
    watch.stop("imap-poll");
}

/// An IMAP watch refused its EXAMINE, with and without a code.
fn imap_refused() {
    for (name, code) in [("noperm", "NOPERM"), ("nonexistent", "NONEXISTENT")] {
        let addr = imap_serve(ImapScript {
            generations: vec![Vec::new()],
            at: 0,
            idles: Vec::new(),
            idled: 0,
            fetched: 0,
            poll_every: 0,
            refuse: Some(code),
        });
        let home = Home::new(&imap_toml(addr, ""));

        let mut watch = Watch::start(&home, &["--json"]);
        watch.take(1);
        watch.stop(&format!("imap-refused-{name}"));
    }
}

/// `account check` over IMAP: passing, refused, unreachable.
fn imap_checks() {
    let addr = imap_serve(ImapScript {
        generations: vec![vec![(1, "")]],
        at: 0,
        idles: Vec::new(),
        idled: 0,
        fetched: 0,
        poll_every: 0,
        refuse: None,
    });
    let home = Home::new(&imap_toml(addr, ""));
    run(
        "imap-check",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );
    run("imap-check-text", &home, &["-a", "a", "account", "check"]);

    let refused = imap_serve(ImapScript {
        generations: vec![Vec::new()],
        at: 0,
        idles: Vec::new(),
        idled: 0,
        fetched: 0,
        poll_every: 0,
        refuse: Some("NOPERM"),
    });
    let home = Home::new(&imap_toml(refused, ""));
    run(
        "imap-check-refused",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );

    let toml = format!(
        "[accounts.a]\nimap.server = \"imap://127.0.0.1:{}\"\nimap.mailbox = \"INBOX\"\n",
        closed_port()
    );
    let home = Home::new(&toml);
    run(
        "imap-check-unreachable",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );
    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(1);
    watch.stop("imap-watch-unreachable");
}

/// A JMAP account on `addr`, with `extra` lines.
fn jmap_toml(addr: SocketAddr, extra: &str) -> String {
    format!(
        "[accounts.a]\njmap.server = \"http://{addr}/session\"\njmap.mailbox = \"INBOX\"\n\
         jmap.auth.bearer.token.raw = \"T1\"\n{extra}"
    )
}

/// A JMAP watch polling, a message arriving at the second round, its
/// envelope read by its hook.
fn jmap_poll() {
    let addr = jmap_serve(JmapScript {
        held: 1,
        arrive_at: 2,
        ..Default::default()
    });
    let extra = format!(
        "jmap.watch.poll.interval = 1\njmap.hooks.on-message-add.command = {}\n",
        hook("added $id $subject $sender")
    );
    let home = Home::new(&jmap_toml(addr, &extra));

    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(2);
    watch.stop("jmap-poll");

    run(
        "jmap-check",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );
}

/// A JMAP watch on its event stream, a state pushed once.
fn jmap_push() {
    let addr = jmap_serve(JmapScript {
        held: 1,
        push: true,
        ..Default::default()
    });
    let home = Home::new(&jmap_toml(addr, "jmap.watch.push.ping = 1\n"));

    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(2);
    watch.stop("jmap-push");
}

/// A JMAP server refusing the session: 403, 429, 401.
fn jmap_refused() {
    for status in [401, 403, 429] {
        let addr = jmap_serve(JmapScript {
            refuse: status,
            ..Default::default()
        });
        let home = Home::new(&jmap_toml(addr, ""));
        run(
            &format!("jmap-check-{status}"),
            &home,
            &["--json", "-a", "a", "account", "check"],
        );

        let mut watch = Watch::start(&home, &["--json"]);
        watch.take(1);
        watch.stop(&format!("jmap-watch-{status}"));
    }

    let toml = format!(
        "[accounts.a]\njmap.server = \"http://127.0.0.1:{}/session\"\njmap.mailbox = \"INBOX\"\n\
         jmap.auth.bearer.token.raw = \"T1\"\n",
        closed_port()
    );
    let home = Home::new(&toml);
    run(
        "jmap-check-unreachable",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );
}

/// A DAV watch over an arrival, an edit and a removal, one per listing.
fn dav_watch(backend: &str, collection: &str, path: &'static str) {
    let first: &'static str = if backend == "caldav" {
        "/cal/alice/work/a.ics"
    } else {
        "/book/alice/default/a.vcf"
    };
    let second: &'static str = if backend == "caldav" {
        "/cal/alice/work/b.ics"
    } else {
        "/book/alice/default/b.vcf"
    };
    let addr = dav_serve(DavScript {
        path,
        listings: vec![
            vec![(first, "1")],
            vec![(first, "1"), (second, "1")],
            vec![(first, "2"), (second, "1")],
            vec![(second, "1")],
        ],
        listed: 0,
        refuse: 0,
    });
    let name = path.rsplit('/').next().unwrap();
    let toml = format!(
        "[accounts.a]\n{backend}.server = \"http://{addr}\"\n{backend}.{collection} = \"{name}\"\n\
         {backend}.watch.poll.interval = 1\n"
    );
    let home = Home::new(&toml);

    let mut watch = Watch::start(&home, &["--json"]);
    watch.take(4);
    watch.stop(&format!("{backend}-watch"));

    run(
        &format!("{backend}-check"),
        &home,
        &["--json", "-a", "a", "account", "check"],
    );
}

/// `account check` over DAV: refused and unreachable.
fn dav_checks() {
    for status in [401, 403, 507] {
        let addr = dav_serve(DavScript {
            path: "/cal/alice/work",
            listings: vec![Vec::new()],
            listed: 0,
            refuse: status,
        });
        let toml = format!(
            "[accounts.a]\ncaldav.server = \"http://{addr}\"\ncaldav.calendar = \"work\"\n"
        );
        let home = Home::new(&toml);
        run(
            &format!("caldav-check-{status}"),
            &home,
            &["--json", "-a", "a", "account", "check"],
        );
    }

    let toml = format!(
        "[accounts.a]\ncarddav.server = \"http://127.0.0.1:{}\"\ncarddav.addressbook = \"default\"\n",
        closed_port()
    );
    let home = Home::new(&toml);
    run(
        "carddav-check-unreachable",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );

    let missing = dav_serve(DavScript {
        path: "/cal/alice/other",
        listings: vec![Vec::new()],
        listed: 0,
        refuse: 0,
    });
    let toml =
        format!("[accounts.a]\ncaldav.server = \"http://{missing}\"\ncaldav.calendar = \"work\"\n");
    let home = Home::new(&toml);
    run(
        "caldav-check-missing",
        &home,
        &["--json", "-a", "a", "account", "check"],
    );
}

/// The responder of the change folder's oracle/tools: a loopback HTTP
/// `CONNECT` proxy ending TLS with a CA of its own, answering the vendor
/// APIs from `routes` and logging each request.
struct Responder {
    child: Child,
    port: u16,
    ca: PathBuf,
    log: PathBuf,
}

impl Responder {
    fn start(home: &Home, routes: &str) -> Self {
        let bin = env::var_os("CARILLON_ORACLE_RESPONDER")
            .expect("CARILLON_ORACLE_RESPONDER names the responder of oracle/tools");
        let port = closed_port();
        let ca = home.path().join("ca.pem");
        let log = home.path().join("requests.jsonl");
        let routes_path = home.path().join("routes.json");
        fs::write(&routes_path, routes).unwrap();

        let child = Command::new(bin)
            .arg(format!("127.0.0.1:{port}"))
            .arg(&ca)
            .arg(&routes_path)
            .arg(&log)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        for _ in 0..100 {
            if fs::metadata(&ca).is_ok_and(|meta| meta.len() > 0) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        Self {
            child,
            port,
            ca,
            log,
        }
    }

    /// The configuration lines of a `backend` block reaching the
    /// responder.
    fn block(&self, backend: &str) -> String {
        format!(
            "{backend}.auth.token.raw = \"T\"\n\
             {backend}.proxy.url = \"http://127.0.0.1:{}\"\n\
             {backend}.tls.cert = {:?}\n",
            self.port,
            self.ca.display().to_string(),
        )
    }

    /// Records the distinct requests the responder answered, as method
    /// and target, sorted.
    fn record(&self, name: &str) {
        let log = fs::read_to_string(&self.log).unwrap_or_default();
        let mut seen: Vec<String> = log
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .map(|row| format!("{} {} {}", row["host"], row["method"], row["target"]))
            .collect();
        seen.sort();
        seen.dedup();
        fs::write(out().join(format!("{name}-requests")), seen.join("\n")).unwrap();
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The routes every vendor leg answers from: a baseline, one change at
/// the first round, nothing past it.
const ROUTES: &str = include_str!("../cairn/changes/archive/coroutine-v2/oracle/routes.json");

/// The four vendor APIs through the responder: a watch reporting one
/// arrival, a passing check, and a check refused 403.
fn vendors() {
    for (backend, collection) in [
        ("msgraph", "msgraph.mailbox = \"Inbox\""),
        ("gmail", "gmail.mailbox = \"INBOX\""),
        ("gcal", "gcal.calendar = \"primary\""),
        ("gpeople", "gpeople.addressbook = \"contacts\""),
    ] {
        let home = Home::new("");
        let responder = Responder::start(&home, ROUTES);
        let toml = format!(
            "[accounts.a]\n{collection}\n{}{backend}.watch.poll.interval = 1\n",
            responder.block(backend)
        );
        fs::write(home.path().join("config.toml"), toml).unwrap();

        let mut watch = Watch::start(&home, &["--json"]);
        watch.take(2);
        watch.stop(&format!("{backend}-watch"));
        run(
            &format!("{backend}-check"),
            &home,
            &["--json", "-a", "a", "account", "check"],
        );
        responder.record(&format!("{backend}-watch"));

        let home = Home::new("");
        let refused = Responder::start(&home, "[]");
        let toml = format!("[accounts.a]\n{collection}\n{}", refused.block(backend));
        fs::write(home.path().join("config.toml"), toml).unwrap();
        run(
            &format!("{backend}-check-404"),
            &home,
            &["--json", "-a", "a", "account", "check"],
        );
    }
}
