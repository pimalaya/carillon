---
cairn: log
change: the-tables-need-no-network
landed: 2026-12-14
---

# The tables need no network

The owner's ruling of 2026-12-14: a build that talks to no network compiles no network host, and every build parses the same configuration. A build of the local backends alone (`maildir`, `pimdir`) compiled no network host already, but loaded the account's `tls` and `proxy` tables unread (serde's `IgnoredAny`), pimalaya-config modelling them only beside their projection onto io-net-std: a malformed table was accepted there and refused by a network build. pimalaya-config now models the tables in its `net` feature, with no network crate, and the projection in `net-std` (pimalaya-config cairn/log/2026-12-14-the-tables-need-no-network.md).

## What landed

- Cargo.toml: pimalaya-config takes `net` beside `toml` on its dependency line, so every build reads the tables; the eight network features turn on `pimalaya-config/net-std` where they turned on `net`. The lock records pimalaya-config by path while the config change is local (an untracked .cargo/config.toml).
- src/config.rs: the account's `proxy` and `tls` are pimalaya-config's `ProxyConfig` and `TlsConfig` in every build, their `IgnoredAny` stand-ins gone; dead code is allowed on the two fields without the `network` cfg, a build that reads them and uses neither. Handing them to the backends (`with_inherited_network`) and `tls_check` stay under `network`.
- src/app.rs: `profile_view` comes from `pimalaya_config::net::view`.
- tests/backend_not_built.rs: `a_malformed_tls_or_proxy_table_is_still_refused`, a build without `imap` refusing `tls.client.cert` without its `key`, `tls.rustls.cypto` and `proxy.user`. Against the pushed tree it fails, `account list` exiting 0.
- .github/workflows/tests.yml: the `features` job fails when the `rustls-ring,maildir`, `rustls-ring,pimdir` or `rustls-ring,maildir,pimdir` build has io-net-std, io-http, io-socks, rustls or native-tls among its normal dependencies (`cargo tree -e normal --prefix none`).
- cairn/spec/daemon.md (the account's `tls` and `proxy` read by every build), cairn/spec/packaging.md (pimalaya-config's `net` and `net-std`, the CI check), CHANGELOG.md.

A network build reads, refuses and connects as before. A local build now refuses a malformed `tls` or `proxy` table as a network build does.

## Checks

- Tests, before (the pushed tree) and after: 254 passed and 10 ignored by default and with all features, per binary the same; with `rustls-ring,maildir` 76 where 75 passed, and with `rustls-ring,maildir,pimdir` 126 where 125 did, the new test, every other binary the same. The first run of the pushed tree on `rustls-ring,maildir,pimdir` lost two timing tests of src/hook/command.rs (`a_command_outliving_its_timeout_grace_is_killed`, `a_shutdown_terminates_what_runs_within_its_grace`) to a machine loaded with four builds; run again alone from a snapshot of the pushed tree, all 125 passed.
- Clippy with `-D warnings` and `--all-targets` clean on the seventeen sets of the `features` job, and with no TLS provider on `pimdir`, `maildir,pimdir` and no feature at all. Rustdoc with `-D warnings` and all features, `cargo fmt --check`, `cargo deny check` and cairn/verify.sh clean.
- The new CI step, run locally with the same commands: the three local builds list none of the five crates. With pimalaya-config's dependency line turned to `net-std` by hand (reverted), the `rustls-ring,maildir` build lists io-net-std, io-http and io-socks and the step fails.
- Nothing ran against a real account or the user's configuration.

Capabilities moved: daemon, packaging.
