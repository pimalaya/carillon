---
cairn: change
id: jmap-watch-on-pim-watch
status: landed
created: 2026-12-22
---

# The JMAP watch on pim_watch

## Why

Step 4 of the Carillon section of io-pim's cairn/changes/the-family-on-endpoints/proposal.md, as r6-c5.md orders it ("Brainstorm of 2026-12-22"): the IMAP watch already runs io-pim's `pim_watch`; io-jmap now implements `PimWatch` (its change the-pim-watch), so Carillon's own JMAP watcher (rounds, the event stream, the relist after `cannotCalculateChanges`, the JMAP branch of the account loop) goes the same way.

## What

- src/jmap.rs: `watch` runs one `PimRun::watch` over every collection the block configures, on an app of its own, over `JmapPimConfig` behind a `FreshEndpoint`, its net module renewing the view per connection; `PimChange` translated into `WatchEvent` with v1's keyword table (`$deleted` kept as is); `Resolver`, a second session reading an arrival's envelope. The v1 rounds, stream, listing and their tests go (their behaviour is io-jmap's, tested there).
- src/watch.rs: `watch_jmap`, one `session-opened` naming every collection, none for a session renewed silently; `watch_options` and `resolve_added` shared with IMAP.
- src/endpoint.rs: `FreshEndpoint` and `retried_once` (moved from src/imap.rs) built for IMAP and JMAP.
- v1's behaviour is kept, its two JMAP bugs included (`$deleted` not reported under `Deleted`; a recreated mailbox followed on its old id). What moves: a lost session resumes from what it knew (changes made during an outage reported), an envelope is read on a second session, and a push watch's requests share the stream's silence.

## Reworked on 2026-12-24, before it landed

The first version ran one session per domain and lost the session on a failed round, as io-pim's watch then followed one collection and had no silent retry. The owner agreed on 2026-12-24 to give io-pim both (its change a-watch-of-several-collections), so v1's one session, silent retry and mailbox lookup ignoring case are back.
