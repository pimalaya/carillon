---
cairn: log
change: the-app-catalogue
landed: 2026-12-09
---

# The app catalogue

Phase 6 of io-free's change the-app-catalogue (io-free cairn/changes/the-app-catalogue): carillon runs every coroutine on one catalogue declared with io-free's `app!`, its libraries' extension traits replacing the client traits it implemented, pimalaya-stream and io-proxy gone. Not committed: the lead commits after review.

## What landed

- src/app.rs: the catalogue per feature set (net, env, fs, process, notify; with IMAP also time, io-imap's tag and the watch module; no net module without a network backend), `AppView` (one backend's `tls` and `proxy` projected by pimalaya-config's `profile_view` as profile 0, connect and write bounded at 60 seconds, the silence and the shutdown flag), `App::from_view` (the terminal lent to secret commands) and `app::boot` (a default view, for the loader, the secret commands, the notifications and Maildir).
- src/app/net.rs: io-free-hosts' `net::std` behind carillon's module, each read asking no zero timeout cut in one-second slices that see a shutdown, a silence labelled "Server sent nothing for N seconds"; src/app/time.rs: sleeps a shutdown ends at once; src/app/watch.rs: the IMAP watch's opening and changes handed to a sink the backend lends for the run; src/app/unbuilt.rs: the notify module of a build without `notify`.
- Backends: IMAP on `ImapRun`, `ImapWatchRun` and `ImapSession`, the resolver an app of its own on the session's view; JMAP, Graph, Gmail, Google Calendar and People on their `*Run` traits over src/http.rs's `HttpHost` (an app beside the library's session state); DAV through `WebdavSession::run`; Maildir on `MaildirRun` over the boot app. src/net.rs, src/config/proxy.rs and src/config/tls.rs removed (pimalaya-config's `net` tables instead), every hand-written pump loop with them.
- Configuration: `Config::load` runs `pimalaya_config::toml::load` on the boot app, `ConfigMissingError` still the failure alone; `shell::expanded` replaces the removed expanders; a build without `notify` refuses a notification as it loads, "Missing `notify` cargo feature", through a `deserialize_with`.
- Secrets: the account's credential resolved per connection through a fresh `SecretResolver` run on the connection's app, so a rotated token is still picked up by a reconnect (*The daemon owns the connection lifecycle*); the proxy password with the view, once per session; `account check` one resolver per account. The brief of phase 6 asked for one resolver filled at startup and read with `get`; that would hold an expiring OAuth token for the life of the watch and break the requirement and its tests (`a_round_retried_presents_the_credential_resolved_again`), so it was not done.
- Hooks: notifications through the notify module (`Notification::send`), commands children of the watch built from `argv()`. The sound of an `AUDIO` alarm's notification is gone with notify-rust's API.
- Tests: the scripted network is a variant of the net module (`AppNet::script`, src/http_script.rs); the http.rs tests rewritten on `HttpRun`; the live suites on a test-side catalogue in tests/common (`Oauth20Run` for the tokens).

## Capabilities moved

- [packaging](../spec/packaging.md): *Carillon is an io-free host* rewritten for the catalogue; *The TLS provider is pimalaya-stream's* replaced by *The TLS provider is io-free-hosts'*.
- [daemon](../spec/daemon.md): *The daemon owns the connection lifecycle* (the proxy password once per session), *An alarm hook templates against its firing* (no sound), *A wait is ended by its host* (the catalogue's net and time modules).

## Checks

- `cargo test` (all features and default): 209 unit tests and 41 integration tests pass, 10 ignored (9 live, the oracle), as before; the suite without imap (`rustls-ring,maildir`) passes, 33 unit tests as before.
- clippy `--all-targets -D warnings` over the 17 sets of the CI `features` job, fmt, `cargo doc` with warnings denied: clean. `cargo tree -d` names no io- or pimalaya- crate twice; a `maildir` build compiles no TLS library.
- The oracle of coroutine-v2 (tests/oracle.rs with its responder) run on the new binary: 61 records, identical to oracle-8345218 under `diff -r` (IMAP idle and poll, JMAP poll and push, CalDAV and CardDAV, the four vendor APIs through the responder's HTTP `CONNECT` proxy and pinned certificate, checks passing, refused and unreachable).
- Built with local path patches for io-free, io-free-hosts, io-socks, io-http, io-oauth, io-imap, io-jmap, io-msgraph, io-webdav, io-gcal, io-gpeople, io-gmail, io-maildir and pimalaya-config; Cargo.lock holds path entries until the lead relocks.
