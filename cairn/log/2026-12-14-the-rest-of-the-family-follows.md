---
cairn: log
change: the-rest-of-the-family-follows
landed: 2026-12-14
---

# On the split core

Carillon's part of io-free's change the-rest-of-the-family-follows (io-free cairn/changes/the-rest-of-the-family-follows), after Himalaya's on the-core-knows-no-request: io-free names no request any more, the requests live in one crate per domain (io-net, io-fs, io-env, io-process, io-random, io-time, io-notify) and the hosts in one crate per domain and runtime (io-net-std, io-fs-std, io-env-std, io-process-std, io-random-std, io-time-std), the notifications in one crate per backend (io-notify-dbus, io-notify-rust). io-free-hosts leaves the manifest. Nothing a user sees changes.

## What landed

- Cargo.toml: io-free-hosts out; io-env, io-fs, io-notify and the env, fs and process std hosts in; io-net and io-net-std behind every network backend feature where `io-free-hosts/net` was, io-random-std and io-time behind `imap`; io-notify-dbus (Linux and the BSDs) and io-notify-rust (macOS and Windows) behind `notify` with the targets io-free-hosts' `notify-dbus` and `notify-rust` had; io-net-std and io-time-std as dev-dependencies for the live suites' catalogue. The `rustls-ring`, `rustls-aws` and `native-tls` features forward to io-net-std where they forwarded to io-free-hosts, `vendored` to `io-net-std?/vendored`, `io-notify-dbus?/vendored` and `io-pimdir?/vendored`. Every family crate of the graph is pinned by git in `[patch.crates-io]`: io-free, the domains, the std hosts, the notify hosts and io-socks on master, the protocol libraries and pimalaya-config on coroutine-v2.
- src/app.rs: the catalogues name `io_env_std`, `io_fs_std`, `io_process_std` and, with IMAP, `io_random_std`; `notify` is `io_notify_dbus` or `io_notify_rust` as `io_free_hosts::notify::dbus` or `rust` was. io-imap's `tag` module is gone from the IMAP catalogue, as in Himalaya's d2631aa6: io-imap draws each command's tag from the random module.
- src/app/net.rs: carillon's net module wraps io-net-std's `NetHostStd`, its slot `io_net::NetSlot`, its reads answered through `io_net::NetAnswer`; its tests ask through `io_net::NetAsk`. src/app/time.rs serves io-time's group (`io_time::TimeSlot`), src/app/unbuilt.rs io-notify's (`io_notify::NotifySlot`).
- Imports: `io_free::net::*` became `io_net::*`, `io_free::time::*` `io_time::*`, `io_free::notify::*` `io_notify::*`, `io_free::fs::path::FsPath` `io_fs::path::FsPath`, `Handle` and `ReadView` come from `io_free::buffer`; `io_free_hosts::net::std`, `view` and `proxy` became `io_net_std`, `view` and `proxy`; `fs_path_from_std` comes from io-fs-std.
- src/http_script.rs: the test net module takes its types from io-net and no longer forgets a closed stream's buffer by hand: io-free's pump does it as it hands the close out.
- Build reach: io-free-hosts' `net` feature, in every network backend, switched on its whole target-gated declaration, `notify-dbus` included, so a build without `notify` still built and linked libdbus (and `vendored` built it from source). io-notify-dbus is reached through `notify` alone: such a build no longer builds or links libdbus. Nothing changes at runtime, a build without `notify` already ran the unbuilt module.
- tests/common/mod.rs: the live suites' catalogue names `io_net_std`, `io_env_std` and `io_time_std`.
- Docs naming io-free-hosts (src/app.rs, src/app/net.rs, src/maildir.rs, CONTRIBUTING.md, the CHANGELOG's catalogue, notification and TLS entries) name the new crates.

## Capabilities moved

- [packaging](../spec/packaging.md): *Carillon is an io-free host* names the std hosts and the notify hosts; *The TLS provider is io-free-hosts'* became *The TLS provider is io-net-std's*, `vendored` reaching io-net-std, io-notify-dbus and io-pimdir.

## Checks

- Tests against the reference tree (2a096db with its `tag: io_imap::tag;` line dropped, as io-imap a1ae38f removed the module, built on the pre-split sources of io-free 6888fc1, io-free-hosts, io-socks 2b07101, io-http 8cb932f, io-oauth 1579703, io-imap a1ae38f, io-jmap 1332337, io-msgraph e20068a, io-gmail c8310a5, io-maildir 6f8494c, pimalaya-config d8a1701, io-webdav, io-gcal and io-gpeople at their committed heads): 213 unit and 41 integration tests passed, 10 live ignored, by default and with all features; 33 unit and 42 integration tests passed, 1 ignored, with `--no-default-features --features rustls-ring,maildir`; the same names and outcomes on both sides. Clippy with `-D warnings` clean on every feature set of the CI matrix, plus `notify` alone and `maildir,notify,vendored`; rustdoc with `-D warnings`, fmt and cargo-deny clean; no io-free-hosts in `cargo tree --all-features`.
- Outputs against the reference binary (both built in debug with the default features), run in a namespace with no network, no DNS and no session bus: 175 offline cases, every `--help`, `-h` and `help` of the command tree, the version, usage errors, the completion, manual and JSON Schema generators, the missing, broken and refused configurations, `account list` and `account check` over every backend (Maildir and pimdir stores in a scratch directory, IMAP, JMAP and DAV on a closed loopback port, a proxy on a closed loopback port, the vendor APIs failing to resolve), and `watch` over a scratch Maildir (an arrival and a flag firing command hooks) and over failing IMAP, Maildir and Gmail sessions, each ended by SIGINT, in text and `--json`. Every stdout, stderr and exit code is identical but for the build's git line in the manual pages (the reference was built from an archive). No notification was configured.
- Nothing ran against a real account, a provider or the user's configuration.
