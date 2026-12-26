---
cairn: change
id: on-endpoints
status: landed
created: 2026-12-22
---

# Mail sessions on endpoints, the IMAP watch on pim_watch

## Why

Steps 1 to 3 of the Carillon section of io-pim's cairn/changes/the-family-on-endpoints/proposal.md, the watch redesigned by its r6-c5.md ("Brainstorm of 2026-12-22"): the family's applications open their sessions through io-pim endpoints over each library's binding, and io-pim now owns a watch (`pim_watch`) with its reconnection, emitting io-free events. Carillon kept its own session code per backend (host types, header builders, an IMAP watch slot and reconnection loop) that the bindings and `pim_watch` now hold.

## What

- Relock: io-free, io-pim and io-imap path-pinned in `[patch.crates-io]`, io-pimdir on its git master (io-maildir's `pim` feature needs it), every other family crate on its pushed head. io-pim and io-time-std become normal dependencies of every build; `base64` moves to the dev-dependencies (tests/jmap.rs alone uses it).
- The catalogue: the time module in every build (carillon's own with a network backend, io-time-std's otherwise, `clock` choosing), serving io-time's new `Wall`; an events module (`events: crate::app::events;`) handing each `PimEvent` to a sink the IMAP watch sets for its run; src/app/watch.rs, the slot of the old IMAP watch vocabulary, removed.
- IMAP: an `imap` block translates into io-imap's `ImapPimConfig` (its `idle_timeout` from `imap.watch.idle.timeout`) and its SASL secret; `account check` and the envelope resolver open a `PimEndpoint`; the watch is `PimRun::watch` on an endpoint clearing its memo at each opening (`FreshEndpoint`, so the credential is resolved per attempt), with Carillon's backoff (2 s, 300 s, healthy after 60 s) as `PimWatchOptions` and the `ImapMailboxWatchState` kept for the account. Each `PimChange` becomes Carillon's `WatchEvent`s (one per flag), `Session(Watching)` its `session-opened`, `Lost` its `session-lost` (none while shutting down). The IMAP branch of the account loop, `WatchEnd`, `watch_end`, `watch_idle`, `watch_poll`, `connect` and `ImapHost` go; the resolver keeps v1's raw EXAMINE and ENVELOPE fetch (no envelope-get capability exists) and its one retry (`retried_once`).
- JMAP, Gmail, Microsoft Graph: each connection opens a `PimEndpoint` of `JmapPimConfig`, `GmailPimConfig` or `MsgraphPimConfig` on its own app (`EndpointHost`), the secret resolved by Carillon's `SecretResolver` and handed raw, so `account check` still runs each command once; the protocol requests run on the endpoint's session. `JmapHost`, `GmailHost` and `MsgraphHost` alias `EndpointHost`; `jmap::http_auth` and the bearer headers go. Their rounds, retries (`poll::retried`) and push stream are unchanged.
- Maildir: the store comes from the binding (`MaildirPimConfig`), `MaildirHost` holding it beside its app.
- `error::pim` turns a binding's `PimError` into Carillon's report, its code mapped (`disconnected`, `secret`, `session`, `backend`, `unsupported` print `null`).
- io-imap (path-pinned, uncommitted): a recreated mailbox takes a new baseline silently, and `ImapPimConfig::idle_timeout` (io-imap cairn/changes/archive/watch-on-events).

Behaviour kept from v1.0.0 but where stated in the delta: an IMAP mailbox recreated (another UIDVALIDITY) now takes its new baseline inside the watch, with no `session-lost`. The IMAP watch's proxy password is still resolved at each reconnection: its app's net module builds its view again at each connection but the first ([`AppNet::renew`]).
