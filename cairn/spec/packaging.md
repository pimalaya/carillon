---
cairn: spec
capability: packaging
status: current
---

# Packaging

How carillon is built: what its dependency tree carries and what it leaves out.

### Requirement: Hosts are ASCII
carillon SHALL build url's IDNA without a Unicode back end, `idna_adapter` being pinned to 1.0.0 in Cargo.toml, so no ICU4X crate reaches the tree. A host SHALL be written in ASCII, an internationalised one in its Punycode form (`xn--…`), and an `http` or `https` URL with a non-ASCII host (a CalDAV or CardDAV `server` or `home`, a JMAP server, an HTTP proxy) SHALL be refused when parsed: a DAV `home` when the configuration loads, a DAV or JMAP `server` when the account connects. A DAV `home`, a DAV `server` and a JMAP `server` SHALL be refused naming the host and the way out, "Host `bücher.example` is not ASCII: write it in its Punycode form (xn--...)". IMAP servers are URLs of a scheme url keeps opaque, which never reaches IDNA: their host is written in ASCII as well. The Microsoft Graph, Gmail, Google Calendar and Google People hosts are fixed ASCII names.

#### Scenario: An internationalised CalDAV home
- **GIVEN** `caldav.home = "https://bücher.example/dav/calendars/alice/"`
- **WHEN** the configuration loads
- **THEN** it is refused naming `bücher.example` and its Punycode form, and the same account loads with `caldav.home = "https://xn--bcher-kva.example/dav/calendars/alice/"`

### Requirement: Carillon is an io-free host
carillon SHALL run every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople and io-maildir on hosts of its own, answering the network with pimalaya-stream's `NetHost`, the filesystem with its `FsHost` and HTTP with io-http's `HttpLayer`, and SHALL name no std client of a family crate under src/. The JMAP, Microsoft Graph, Gmail, Google Calendar, Google People and Maildir backends SHALL implement their library's client trait over that host, and the DAV backends SHALL run io-webdav's coroutines on it, addressing collections by path, an href a server returns asked of the configured server under its path alone. The IMAP backend SHALL run io-imap's coroutines over one vocabulary of carillon's own, holding the network group, the tag, the clock, the sleep and the watch's two requests, the watch being no method of io-imap's client trait. A host SHALL be built per session, from the backend's TLS and proxy and a credential resolved for it, and dropped with the session. The pimdir backend SHALL keep io-pimdir 1.x's reader, which is no io-free coroutine and brings no family crate. The live suites MAY use the std clients, as dev-dependencies. A build SHALL hold one version of each family crate.

#### Scenario: No std client in the sources
- **GIVEN** the sources of carillon
- **WHEN** `grep -rn ClientStd` runs over src/
- **THEN** it prints nothing

#### Scenario: One version of each family crate
- **GIVEN** any feature set the CI `features` job builds
- **WHEN** `cargo tree -d` runs
- **THEN** it names no io- crate and no pimalaya- crate twice

### Requirement: The TLS provider is pimalaya-stream's
The `rustls-ring`, `rustls-aws` and `native-tls` features SHALL forward to pimalaya-stream alone, no protocol library carrying a TLS feature, and `vendored` SHALL forward to pimalaya-stream, io-pimdir and pimalaya-config. A backend feature SHALL build alone with a provider, and `maildir` with none.

#### Scenario: A Maildir build without TLS
- **GIVEN** `cargo build --no-default-features --features maildir`
- **WHEN** it builds
- **THEN** no TLS library is compiled

### Requirement: Minimum Rust version
carillon SHALL declare `rust-version = "1.92"`, the single minimum of the Pimalaya family.

