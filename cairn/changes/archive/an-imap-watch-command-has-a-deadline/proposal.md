---
cairn: change
id: an-imap-watch-command-has-a-deadline
status: landed
created: 2026-12-07
---

# An IMAP watch command has a deadline

## Why

Open question 12 of coroutine-v2 (raised by its fresh review): the IMAP watch dropped the host's silence once its session was open (src/imap.rs `set_silence(None)`), as 1.0.0 did, so a server that never completed a command of the watch (the DONE ending an IDLE, an EXAMINE, a UID FETCH) held the account's thread until carillon was restarted, every later arrival missed.

## What

Owner ruling of 2026-12-07 ("Oui à tout" on the open questions): the watch's commands keep the 60-second silence every other request has. An IDLE is unaffected: io-imap's watch asks each of its reads with its own deadline, which carillon's host answers before its silence. A timed-out command is a lost connection, so the watch is reopened after its backoff and resumes from what it knew; nothing is lost.

## Recorded with it, not changed here

The same ruling sets aside for later, each a change of its own:

- Question 13: a shutdown cuts reads within a second but not a connect, a TLS handshake or a write (up to 60 s each); ending those waits needs an interruption hook in pimalaya-stream, set aside with linux's step D.
- Question 6: ending the IDLE with DONE at shutdown instead of closing the stream (io-imap#8).
- Question 14: a Maildir that disappears reports every message removed, then added again (io-maildir reads a missing directory as an empty listing), as in 1.0.0.
