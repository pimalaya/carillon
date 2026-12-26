---
cairn: log
change: no-user-visible-change
landed: 2026-12-09
---

# No user-visible change

Phase 6b of io-free's change the-app-catalogue: carillon follows the core's follow-ups (io-free 84df986, io-free-hosts fe5300a, pimalaya-config 1db01d3) and undoes the three differences its port introduced, under the owner's ruling that the catalogue changes nothing a user sees. Not committed: the lead commits after review.

## What landed

- The `AUDIO` alarm's notification asks for `alarm-clock-elapsed` again (src/hook.rs, `Notification::sound_name`); the CHANGELOG "Removed" entry is gone and the alarm requirement says it again.
- The proxy password is resolved again for each connection, with the credential and in the order of coroutine-v2 (IMAP and JMAP the credential first, DAV, Graph and Google the proxy first): each backend's `open` or `connect` builds its own `AppView`, the session keeping only its shutdown flag; the IMAP watch and resolver take their former signatures back. As before the port, a proxy table refused for its URL or a missing username runs no password command. The CHANGELOG entry is gone and the lifecycle requirement names the proxy password.
- `Config::load` hands pimalaya-config's loader each `-c` path as an `FsPath` (`fs_path_from_std`), so a path that is not UTF-8 is read exactly; the CHANGELOG note is gone.
- The IMAP catalogue holds io-free-hosts' random module, io-imap's SCRAM coroutine drawing the client nonce (18 random bytes, 24 base64 characters) that carillon drew with `rand`; `rand` leaves the manifest.
- Owned views: `AppView::net` is an `Arc<NetView>`, the net and time modules view an `Arc<AppView>` and `App::from_view` takes the view whole, so the HTTP hosts hold an `App<'static>`; the JMAP and DAV tests leak no view. The live suites' catalogue takes its `NetView` through a newtype.
- The environment's proxy: carillon's port wrote no note on its order, so nothing is removed; the spec's reading (first set variable, `no_proxy`, loopback) is what io-free-hosts restored.

## Capabilities moved

- [daemon](../spec/daemon.md): *The daemon owns the connection lifecycle* (a proxy password per attempt, scenario *A proxy password for each connection*), *An alarm hook templates against its firing* (the `AUDIO` sound).

## Checks

- `cargo test --all-features`: 213 unit tests (209 before, four new: `an_audio_alarm_notification_asks_for_the_alarm_sound`, `each_connection_resolves_the_proxy_password_again`, `a_refused_proxy_runs_no_password_command`, `a_path_that_is_not_utf8_is_read_exactly`) and 41 integration tests pass, 10 ignored; default features the same; `rustls-ring,maildir` 33 unit tests as before. The two proxy tests fail against the port's behaviour (one run instead of two with the secrets kept for the session, a run for a refused table).
- clippy `--all-targets -D warnings` over the CI `features` sets, fmt, `cargo doc` with warnings denied: clean.
