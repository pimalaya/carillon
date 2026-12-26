---
cairn: change
id: the-app-catalogue
status: landed
created: 2026-12-09
---

# The app catalogue

## Why

Phase 6 of io-free's change the-app-catalogue (io-free cairn/changes/the-app-catalogue): the family libraries ship no client any more but extension traits over io-free's `Run` (`ImapRun`, `ImapWatchRun`, `JmapRun`, `WebdavRun`, `MsgraphRun`, `GmailRun`, `GcalRun`, `GpeopleRun`, `MaildirRun`), pimalaya-stream gives way to io-free-hosts' modules, and pimalaya-config became I/O-free: its loader is a coroutine, a secret command runs through `ProcessExec`, a notification is sent through `NotifySend`, a command gives its `argv()`, and the TLS and proxy tables are its own (`net` feature), projected onto io-free-hosts' `NetView`. Every application declares one catalogue with `app!` and runs those coroutines on it.

## What

- src/app.rs declares the catalogue: carillon's net module (src/app/net.rs, io-free-hosts' `net::std` with each read cut in one-second slices that see a shutdown, the silence a read waits and the label "Server sent nothing for N seconds"), io-free-hosts' `env::std`, `fs::std`, `process::std` (the terminal lent to a secret command) and the notify module chosen per target as comodoro does (`notify::dbus` on Linux and the BSDs, `notify::rust` on macOS and Windows, the app-local src/app/unbuilt.rs without the `notify` feature); with IMAP, carillon's time module (sleeps a shutdown ends at once), io-imap's tag module and the app-local watch module handing the watch's opening and changes to the backend. A build without a network backend has no net module.
- `AppView` is the configuration an `App` is built from: one backend's `tls` and `proxy` tables projected with pimalaya-config's `profile_view` as profile 0 of a `NetView` (connect and write bounded at 60 seconds), the silence and the shutdown flag. Each session builds one per connection from its view; `app::boot` builds one from a default view for the loader, the secret commands, the notifications and Maildir.
- Every backend calls its library's extension traits on the app of its host (src/http.rs pairs an app with the session state an HTTP library lends its commands); DAV runs io-webdav's coroutines through `WebdavSession::run`. src/net.rs, src/config/proxy.rs and src/config/tls.rs are removed, every hand-written pump loop with them.
- The account's credential is still resolved for each connection, through a fresh `SecretResolver` run on the connection's app, as the spec's lifecycle requires (a rotated token picked up by the next reconnect); the proxy password is resolved with the view, once per session. `account check` keeps one resolver per account.
- Hook commands stay children of the watch built from `argv()` (they get the variables in their environment and a process group of their own, which `ProcessExec` cannot carry).
- Manifest: pimalaya-stream and io-proxy are gone; io-free and io-free-hosts on master, io-socks on master, the protocol libraries on `coroutine-v2`, pimalaya-config on `coroutine-v2`, all by `[patch.crates-io]`.

## User-visible differences

- The notification of an `AUDIO` alarm no longer asks for the `alarm-clock-elapsed` sound: `NotifySendParams` carries a summary and a body only. No configuration key moves.
- A proxy password command runs once per session rather than once per connection.
- A `-c` path that is not UTF-8 is read with its invalid bytes replaced.
