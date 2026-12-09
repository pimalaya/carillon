---
cairn: change
id: no-user-visible-change
status: landed
created: 2026-12-09
---

# No user-visible change

## Why

The owner ruled after the app catalogue (io-free cairn/changes/the-app-catalogue, journal "Owner rulings after the run") that the catalogue is internal machinery: no behaviour a user sees may change. carillon's port (cairn/changes/archive/the-app-catalogue) listed three differences, and the core moved (io-free 84df986, io-free-hosts fe5300a, pimalaya-config 1db01d3) so each can be undone.

## What

- The notification of an `AUDIO` alarm asks for the freedesktop sound `alarm-clock-elapsed` again, through pimalaya-config's `Notification::sound_name`.
- A proxy password command runs again for each connection, resolved with the credential, as before the port.
- A `-c` path that is not UTF-8 is read exactly, through io-free's `FsPath`.
- The IMAP catalogue gains io-free-hosts' random module, which io-imap's SCRAM coroutine draws its client nonce from; carillon draws none and drops `rand`.
- The core's follow-up API: modules own their views (`Arc<AppView>`, `Arc<NetView>`), so no view is leaked, tests included.
