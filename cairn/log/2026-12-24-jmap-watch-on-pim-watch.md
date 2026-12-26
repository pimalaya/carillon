---
cairn: log
change: jmap-watch-on-pim-watch
landed: 2026-12-24
---

# The JMAP watch on pim_watch

The JMAP watch is io-pim's `pim_watch` over io-jmap's `JmapPimConfig` (io-jmap's change the-pim-watch), one for every collection a `jmap` block configures, on an app of its own (src/jmap.rs `watch`, src/watch.rs `watch_jmap`), as the IMAP watch already was. Each `PimChange` is translated with v1's keyword table; an arrival a mail hook wants has its envelope read on a second session (`jmap::Resolver`, `endpoint::retried_once` now shared with IMAP). Carillon's own rounds, event stream, listing, relist after `cannotCalculateChanges` and their loopback tests went: io-jmap holds and tests them. `AppNet::set_silence` went with them; a push watch's app waits three pings (5 seconds at least) for every read.

A session gone stale (a failed round, a stream refused its credential or lost as it reopens) is renewed at once with the credential and the proxy password resolved again, as v1 retried it: `on_open` runs only on a `Watching` that follows an `Opened`, so nothing is printed. The IMAP watch follows io-pim's change a-watch-of-several-collections, its behaviour unchanged.

Gated side by side with v1.0.0 on a local Stalwart. A mailbox spelled in another case, an address book and a calendar of one account, written to in turn, the password rotated, the server restarted: push and poll identical, events and hook variables. One mailbox (append, flags, delete, server stopped and restarted with changes meanwhile, mailbox recreated): push and poll identical but for the two changes of the outage (one message removed, one added with its envelope), now reported where v1 re-baselined them away. IMAP IDLE identical. The two JMAP bugs of v1 are kept (`$deleted` not reported under `Deleted`, a recreated mailbox followed on its old id); the differences left are listed in .lanes/on-endpoints/BUGS.md.

Capabilities moved: daemon (*The daemon owns the connection lifecycle*, *Arrivals are resolved only when a hook wants them*, *Ctrl+C is prompt on every path*, *A watch survives the change it reports*, *A JMAP account watches every domain it configures*).
