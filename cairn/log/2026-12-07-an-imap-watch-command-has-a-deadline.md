---
cairn: log
change: an-imap-watch-command-has-a-deadline
landed: 2026-12-07
---

# An IMAP watch command has a deadline

The IMAP watch keeps the 60-second silence on its commands (src/imap.rs): a server that never completes the DONE ending an IDLE, an EXAMINE or a UID FETCH fails the watch as a lost connection, which is reopened after its backoff and resumes from what it knew, where 1.0.0 and the coroutine-v2 port held the account's thread until a restart. An IDLE keeps waiting as long as the watch's clock asks, each of its reads naming its own deadline. Owner ruling of 2026-12-07 on open question 12 of coroutine-v2.

Verified: `imap::tests::a_done_the_server_never_completes_fails_the_watch` passes, and fails with the old line put back on a lane copy; the I2 mutation of coroutine-v2's table is now caught.

## Capabilities moved

- [daemon](../spec/daemon.md): *Ctrl+C is prompt on every path* names the commands of an IMAP watch among the requests failing after 60 seconds of silence, with the scenario *A DONE the server never completes*.

## Left open

Set aside by the same ruling, each a change of its own: a shutdown during a connect, a handshake or a write (question 13, waits on a pimalaya-stream interruption hook, with linux's step D), DONE at shutdown (question 6), a Maildir that disappears read as emptied (question 14).
