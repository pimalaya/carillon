---
cairn: delta
change: coroutine-v2
---

# Delta: carillon as an io-free host

Capability files: cairn/spec/packaging.md and cairn/spec/daemon.md. Neither is empty. An entry marked with a question number holds only if the owner rules that way (proposal.md section 9); the fold drops or rewrites it otherwise. No config key, exit code, error code or `--json` key moves.

## ADDED Requirements

### Requirement: Carillon is an io-free host
Belongs to cairn/spec/packaging.md.

carillon SHALL run every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople and io-maildir on hosts of its own, answering the network with pimalaya-stream's `NetHost`, the filesystem with its `FsHost` and HTTP with io-http's `HttpLayer`, and SHALL name no std client of a family crate under src/. The JMAP, Microsoft Graph, Gmail, Google Calendar, Google People and Maildir backends SHALL implement their library's client trait over that host, and the DAV backends SHALL run io-webdav's coroutines on it, addressing collections by path, an href a server returns asked of the configured server under its path alone. The IMAP backend SHALL run io-imap's coroutines over one vocabulary of carillon's own, holding the network group, the tag, the clock, the sleep and the watch's two requests, the watch being no method of io-imap's client trait (question 4). A host SHALL be built per session, from the backend's TLS and proxy and a credential resolved for it, and dropped with the session. The pimdir backend SHALL keep io-pimdir 1.x's reader, which is no io-free coroutine and brings no family crate. The live suites MAY use the std clients, as dev-dependencies. A build SHALL hold one version of each family crate.

#### Scenario: No std client in the sources
- **GIVEN** the sources of carillon
- **WHEN** `grep -rn ClientStd` runs over src/
- **THEN** it prints nothing

#### Scenario: One version of each family crate
- **GIVEN** any feature set the CI `features` job builds
- **WHEN** `cargo tree -d` runs
- **THEN** it names no io- crate and no pimalaya- crate twice

### Requirement: The TLS provider is pimalaya-stream's
Belongs to cairn/spec/packaging.md.

The `rustls-ring`, `rustls-aws` and `native-tls` features SHALL forward to pimalaya-stream alone, no protocol library carrying a TLS feature, and `vendored` SHALL forward to pimalaya-stream, io-pimdir and pimalaya-config. A backend feature SHALL build alone with a provider, and `maildir` with none.

#### Scenario: A Maildir build without TLS
- **GIVEN** `cargo build --no-default-features --features maildir`
- **WHEN** it builds
- **THEN** no TLS library is compiled

### Requirement: Minimum Rust version
Belongs to cairn/spec/packaging.md.

carillon SHALL declare `rust-version = "1.92"`, the single minimum of the Pimalaya family.

### Requirement: A wait is ended by its host
Belongs to cairn/spec/daemon.md.

A coroutine owns no stop flag: carillon's host SHALL end its wait. Once a shutdown is requested, the host SHALL answer a pending sleep interrupted at once, and a pending network read interrupted at its next slice, a slice lasting one second at most, on every network backend (question 3). A read asking a zero timeout SHALL be passed to the network as asked, never sliced. A host that timed a read out by its own silence SHALL say so in the failure, "Server sent nothing for N seconds", above the library's error. An IMAP watch interrupted while idle SHALL close its stream without a further command.

#### Scenario: A signal during a JMAP request
- **GIVEN** a JMAP watch whose round waits on a server that stopped answering
- **WHEN** SIGINT is sent
- **THEN** the round ends within a second or so, the watch prints its result and exits 0

#### Scenario: A signal while idling
- **GIVEN** an IMAP watch holding IDLE
- **WHEN** SIGINT is sent
- **THEN** the read is answered interrupted within a second, the watch returns, and its connection is closed

### Requirement: An HTTP backend keeps one connection per origin
Belongs to cairn/spec/daemon.md.

The JMAP, CalDAV, CardDAV, Microsoft Graph, Gmail, Google Calendar and Google People backends SHALL send their requests through io-http's layer, which keeps one connection per origin. A JMAP session SHALL be followed to the origins its `apiUrl` and `eventSourceUrl` name, and a session fetched over https naming another scheme SHALL be refused. An idle connection the server closed SHALL be opened again by the layer before the next request, carrying the credential of the session. A `GET`, `PROPFIND` or `REPORT` lost on a reused connection before any byte of its response SHALL be sent again once; a `POST` SHALL NOT. A redirect SHALL be decided as the coroutine proposes: a DAV discovery redirected elsewhere fails, and the collection is read under the server's path, as before.

#### Scenario: A JMAP server naming another host
- **GIVEN** a JMAP account whose session document names `https://api.example.org/jmap/` for its `apiUrl`, the account's `server` being `https://example.org`
- **WHEN** a round runs
- **THEN** the request is sent to `api.example.org`, on a connection of its own

#### Scenario: A DAV connection closed between two polls
- **GIVEN** a DAV watch whose server closed the connection while it slept
- **WHEN** the next round sends its report
- **THEN** the layer opens a new connection and the report is answered, no round failing

### Requirement: Opening a connection and writing are bounded
Belongs to cairn/spec/daemon.md. Question 2.

Every network host SHALL bound the connect to each resolved address, the proxy and TLS handshakes and each write at 60 seconds, a timeout failing the session as a lost connection.

#### Scenario: A server accepting and never answering the handshake
- **GIVEN** an IMAP account whose server accepts the connection and sends nothing
- **WHEN** a session opens
- **THEN** it fails within about a minute, `session-lost` is printed, and the watch backs off

## MODIFIED Requirements

All in cairn/spec/daemon.md.

### Requirement: The daemon owns the connection lifecycle
"a connection opened inside a session (a round retried on a fresh connection, a JMAP event stream) SHALL present the credential resolved for it, never the one the session started with" keeps its two cases and gains an exception: a connection the HTTP layer opens again by itself, after the server closed it idle, carries the session's credential. A server refusing that credential fails the round, which is retried on a fresh host with the credential resolved again, so the scenario *A token rotated while a JMAP session holds it* stands.

### Requirement: Ctrl+C is prompt on every path
"every connection the daemon opens SHALL carry a read deadline and SHALL hand back the not-ready failures rather than letting the transport retry them away, since the deadline exists to be the wakeup that re-reads the flag" becomes: every network read SHALL be answered by carillon's host in slices of a second at most, each slice looking at the shutdown flag (see *A wait is ended by its host*). The silences keep their values: 60 seconds for a DAV request and an IMAP envelope resolution, and, stated for the first time, 60 seconds for a Microsoft Graph or Google request, 5 seconds for a JMAP request, three pings for the event stream. The paths honoured within a second gain a request in flight on JMAP, Microsoft Graph and the Google APIs (question 3).

### Requirement: A watch survives the change it reports
"A connection a backend's own protocol closes as part of reporting SHALL be reopened before the next request rather than written into" is now the HTTP layer's doing, for every HTTP backend. The retry of a failed round on a fresh connection stays carillon's. An event stream lost on its connection before its head came is opened again as one lost later is.

### Requirement: The TLS handshake is configured under its backend
"Only rustls SHALL read it, native-tls having no ALPN" is removed: both providers offer the list. The three cases of `alpn` (unset, empty, non-empty) do not move.

### Requirement: A network backend reaches its server through a configurable proxy
Added: a proxy URL of another scheme than `socks5`, `socks5h` and `http`, `https` included, SHALL be refused, the failure naming the proxy by its scheme, host and port only. The first proxy variable set in the environment SHALL be the one read, an invalid one failing the connection, never skipped for a direct one. A username and a password SHALL be percent-decoded, and credentials that could never authenticate SHALL be refused. A proxy URL naming a port SHALL be reached on that port.

### Requirement: A JMAP account watches every domain it configures
"All the domains SHALL share one session, one connection and one event stream" becomes: all the domains SHALL share one session and one event stream, the rounds on one connection per origin the session names, the stream on a session and a connection of its own.

## REMOVED Requirements

None.
