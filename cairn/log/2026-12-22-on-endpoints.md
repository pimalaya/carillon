---
cairn: log
change: on-endpoints
landed: 2026-12-22
---

# Mail sessions on endpoints, the IMAP watch on pim_watch

The IMAP, JMAP, Microsoft Graph and Gmail backends open their sessions through io-pim endpoints over their library's binding, and Maildir reads its store from io-maildir's binding. The IMAP watch is io-pim's `pim_watch` over io-imap's binding, run on an app whose new events module hands each `PimEvent` to the watch, with Carillon's backoff as its options and an endpoint clearing its memo at each opening, so the credential is still resolved per attempt; the IMAP branch of the account loop, the watch slot module and the per-backend host and header code went. Relocked with io-free, io-pim and io-imap path-pinned (io-imap's change watch-on-events: a recreated mailbox rebases silently). Gated side by side with v1.0.0 on a local Stalwart and a Maildir (IMAP IDLE and poll, JMAP push and poll, Maildir, an outage recreating the mailbox): the same events and hook variables, error texts aside, but an IMAP mailbox recreated, now rebased inside the watch with no `session-lost`. The IMAP watch's app builds its network view again at each connection but the first, so its proxy password is resolved at each reconnection as in v1. Capabilities moved: daemon, packaging.
