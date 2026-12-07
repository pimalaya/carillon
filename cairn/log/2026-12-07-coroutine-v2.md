---
cairn: log
change: coroutine-v2
landed: 2026-12-07
---

# Carillon as an io-free host

carillon runs every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople and io-maildir on hosts of its own (src/net.rs, src/http.rs, `ImapHost` in src/imap.rs, `MaildirHost` in src/maildir.rs), no std client of a family crate left under src/. The family crates come from their `coroutine-v2` branches by `[patch.crates-io]` git pins (io-proxy among them), io-pimdir, io-sasl, pimalaya-cli and pimalaya-config staying on their releases. Not committed nor pushed: the branch waits for the owner's git grant.

## What landed

- src/net.rs answers pimalaya-stream's `NetHost` with reads in one-second slices that see a shutdown, a silence per host (60 s for DAV, IMAP resolution, Graph and Google, 5 s for JMAP, three pings for an event stream, none for the IMAP watch's commands), its sentence named above the library's error and reset at each run; connect and write bounded at 60 s.
- src/http.rs runs io-http's layer for JMAP, DAV, Graph, Gmail, Google Calendar and Google People: one connection per origin, redirects as the coroutine proposes. DAV runs io-webdav's coroutines by path and asks an href a server returns under its path alone.
- IMAP over a vocabulary of carillon's own: the watch on the account's thread, its state lent from the account's resume, the resolver on a second host dropping a session a fetch failed on, the SCRAM nonce drawn per session.
- A JMAP event stream lost before its head is opened again quietly; its deadline is three pings.
- src/read.rs and src/scripted.rs removed; the vendor unit tests run on a scripted network (src/http_script.rs); the live suites on the libraries' std clients, as dev-dependencies.
- tests/oracle.rs and the change's oracle (a recorded run of master, the responder of oracle/tools for the vendor APIs, its routes).

## Checks

- `cargo test --locked`: 201 unit tests (187 of master, 14 new) and the integration suites pass; clippy with warnings denied is green on the 17 CI sets; the suite without imap passes; `grep -rn ClientStd src` prints nothing.
- The oracle: 61 records (help, schemas, refusals, account list, Maildir, IMAP idle and poll, JMAP poll and push, CalDAV and CardDAV, the four vendor APIs through the responder, checks passing, refused and unreachable); master twice gives one record, and the migrated binary gives the same, under `diff -r`. The oracle compares the presence of error texts, not their wording.
- S3: 6,053 production lines in the connectors and hosts against 5,444 on master (+11.2 %).
- The fresh review's seven findings fixed, each with a test failing on the code before.

## Capabilities moved

- [packaging](../spec/packaging.md): added *Carillon is an io-free host*, *The TLS provider is pimalaya-stream's*, *Minimum Rust version*.
- [daemon](../spec/daemon.md): added *A wait is ended by its host*, *An HTTP backend keeps one connection per origin*, *Opening a connection and writing are bounded*; modified *The daemon owns the connection lifecycle* (a connection the layer reopens carries the session's credential), *Ctrl+C is prompt on every path* (sliced reads, each backend's silence), *A watch survives the change it reports* (the layer reopens; a stream lost before its head reopens), *The TLS handshake is configured under its backend* (both providers offer ALPN), *A network backend reaches its server through a configurable proxy* (the proxy refusals and decoding), *A JMAP account watches every domain it configures* (one connection per origin).

## Left open

- C6b: the Google connectors onto io-google once the three libraries switch to it.
- G: the live job by CI, once the branch is pushed with the owner's grant.
- Questions 12 to 14 of the proposal: a read deadline for the IMAP watch's commands, a shutdown not cutting a connect, a handshake or a write, a vanished Maildir read as emptied.
- The defaults of the proposal's "Defaults taken, to confirm", the 1.1.0 version among them.
- `cargo deny` fails on RUSTSEC-2026-0649 (serde_json 1.0.154), published on 2026-12-07 and shared by master's lock; not bumped here.
- The squash to master and the release, once the libraries are at v1.0.0.
