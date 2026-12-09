---
cairn: tasks
change: the-app-catalogue
---

# Tasks

- [x] src/app.rs and its modules (net, time, watch, unbuilt): the catalogue per feature set, `AppView`, `App::from_view`, `app::boot`
- [x] `Config::load` on the loader coroutine, `ConfigMissingError` kept as the failure a missing configuration gives; the TLS and proxy tables taken from pimalaya-config's `net`
- [x] IMAP on `ImapRun` and `ImapWatchRun`, the watch's requests through the watch module, the resolver on an app of its own
- [x] JMAP, Graph, Gmail, Google Calendar and People on their `*Run` traits, DAV through `WebdavSession::run`, Maildir on `MaildirRun`
- [x] Hooks: notifications through the notify module, commands from `argv()`, the `notify` refusal of a build without the feature
- [x] Tests ported (scripted network as an app's net module, the live suites on a test-side catalogue); the oracle of coroutine-v2 run on the new binary
- [x] Cargo.toml, CHANGELOG, CONTRIBUTING, src/main.rs header, specs packaging and daemon, log
