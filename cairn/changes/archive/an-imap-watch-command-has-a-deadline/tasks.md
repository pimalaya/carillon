---
cairn: tasks
change: an-imap-watch-command-has-a-deadline
---

- [x] The watch keeps the session's silence (src/imap.rs, `set_silence(None)` gone; `Net::set_silence` gated on `jmap` alone). Check: `imap::tests::a_done_the_server_never_completes_fails_the_watch` passes, and fails (the watch still blocked 10 s after a 2 s silence) on a copy with the line put back (lane carillon/q12-mut, 2026-12-07).
- [x] Fold, log, CHANGELOG. Check: daemon.md, cairn/log/2026-12-07-an-imap-watch-command-has-a-deadline.md.
- [x] The I2 line of the coroutine-v2 mutation table is now covered by that test.
