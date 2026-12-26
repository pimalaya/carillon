---
cairn: tasks
change: on-endpoints
---

# Tasks

- [x] Relock: path pins for io-free, io-pim, io-imap; io-pimdir git master; family relocked
- [x] Catalogue: time module in every build with `Wall`, events module, src/app/watch.rs removed
- [x] IMAP on `ImapPimConfig`: probe, resolver, watch on `PimRun::watch` with `FreshEndpoint`
- [x] JMAP, Gmail, Microsoft Graph on `EndpointHost`; Maildir on `MaildirPimConfig`
- [x] `error::pim`, the `endpoint` cfg in build.rs, `base64` dev-only
- [x] io-imap: silent rebase on a recreated mailbox, `idle_timeout`
- [x] cargo test (default, all features, rustls-ring,maildir), clippy on the 17 CI feature sets, fmt
- [x] Gate against v1.0.0 on a local Stalwart and a Maildir: IMAP IDLE, IMAP poll, JMAP push, JMAP poll, Maildir, an outage recreating the mailbox
- [x] Fold, log, archive
