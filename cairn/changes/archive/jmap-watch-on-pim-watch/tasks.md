---
cairn: tasks
change: jmap-watch-on-pim-watch
---

# Tasks

- [x] io-jmap: `PimWatch` for `JmapPimConfig`, several collections on one session (its change the-pim-watch)
- [x] src/jmap.rs on `PimRun::watch`, `translate`, `Resolver`; v1 rounds, stream and listing removed
- [x] src/watch.rs: `watch_jmap` over every domain at once, `watch_options`, `resolve_added` generic
- [x] src/endpoint.rs: `FreshEndpoint` and `retried_once` for IMAP and JMAP; `AppNet::set_silence` removed
- [x] Gate against v1.0.0: JMAP push and poll on one mailbox, then on three domains with a password rotated, IMAP IDLE (.lanes/watch-events/gate/out)
- [x] Spec folded (daemon), log, CHANGELOG
