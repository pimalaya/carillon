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
carillon SHALL run every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople, io-maildir, io-pim and pimalaya-config on one catalogue declared with io-free's `app!` (src/app.rs), and SHALL name no std client of a family crate under src/. The network SHALL be carillon's net module over io-net-std, built from the backend's `tls` and `proxy` tables as pimalaya-config's `profile_view` projects them; the environment, the files and the programs the std host of their domain (io-env-std, io-fs-std, io-process-std), IMAP's randomness io-random-std, the clock carillon's time module with a network backend and io-time-std's otherwise, and the notifications io-notify-dbus on Linux and the BSDs, io-notify-rust on macOS and Windows. The catalogue SHALL declare an events module taking io-pim's `PimEvent`, handing each to the sink its run set. Every network backend SHALL open its sessions through an io-pim endpoint over its library's binding (`ImapPimConfig`, `JmapPimConfig`, `CaldavPimConfig`, `CarddavPimConfig`, `MsgraphPimConfig`, `GmailPimConfig`, `GcalPimConfig`, `GpeoplePimConfig`), the Maildir backend reading its store from `MaildirPimConfig`, and SHALL call their library's extension traits on the session the endpoint keeps; the IMAP and JMAP watches SHALL be io-pim's `pim_watch` over their binding. The DAV backends SHALL give their binding the pinned home set, or else the server, as its home set, so that opening the session sends nothing and carillon discovers the home set itself, only for a collection that needs it; they SHALL run io-webdav's coroutines through its session, addressing collections by path, an href a server returns asked of the configured server under its path alone. An `App` SHALL be built per connection from its backend's view and dropped with it, but for the IMAP and JMAP watches, whose app lives for one run of `pim_watch` and builds its view again at each connection. The pimdir backend SHALL keep io-pimdir 1.x's reader, which is no io-free coroutine. A build SHALL hold one version of each family crate.

#### Scenario: No std client in the sources
- **GIVEN** the sources of carillon
- **WHEN** `grep -rn ClientStd` runs over src/
- **THEN** it prints nothing

#### Scenario: One version of each family crate
- **GIVEN** any feature set the CI `features` job builds
- **WHEN** `cargo tree -d` runs
- **THEN** it names no io- crate and no pimalaya- crate twice

### Requirement: The TLS provider is io-net-std's
The `rustls-ring`, `rustls-aws` and `native-tls` features SHALL forward to io-net-std alone, weakly, no protocol library carrying a TLS feature, so a provider builds no network host in a build without a network backend, and `vendored` SHALL forward to io-net-std, io-notify-dbus and io-pimdir. A backend feature SHALL build alone with a provider, and `maildir` with none. pimalaya-config SHALL come with its `net` feature, the `tls` and `proxy` tables, in every build, and with `net-std`, their projection onto io-net-std, only from the network backend features. The `features` job of .github/workflows/tests.yml SHALL fail when a build of the local backends with a TLS provider (`rustls-ring,maildir`, `rustls-ring,pimdir`, `rustls-ring,maildir,pimdir`) has io-net-std, io-http, io-socks, rustls or native-tls among its normal dependencies.

#### Scenario: A Maildir build without TLS
- **GIVEN** `cargo build --no-default-features --features maildir`
- **WHEN** it builds
- **THEN** no TLS library is compiled

### Requirement: Minimum Rust version
carillon SHALL declare `rust-version = "1.92"`, the single minimum of the Pimalaya family.

### Requirement: Two test levels
Unit tests SHALL live in the closing `mod tests` of the file whose items they test. A failure policy carillon decides SHALL be a function those tests call with its inputs, never a peer they script: a socket read's next step, its slicing and its silence (`read_step`, `sliced`, `Silence`, `labelled` in src/app/net.rs), the one retry of an envelope fetch (`retried_once`), a polling round run again on a fresh client (`poll::retried`), how a JMAP event stream ends (`stream_end`), where a Gmail history listing resumes (`history_step`), and the code each backend reads from a refusal its library builds. Integration tests SHALL live under tests/ and run the built binary on local files, the OS and the live suites. A test file SHALL hold every helper it uses: no module is shared between test files, each live suite holding its own `live` module.
