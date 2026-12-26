---
cairn: delta
change: an-imap-watch-command-has-a-deadline
---

# Delta: an IMAP watch command has a deadline

Capability file: cairn/spec/daemon.md.

## ADDED Requirements

None.

## MODIFIED Requirements

### Requirement: Ctrl+C is prompt on every path (cairn/spec/daemon.md)

The list of requests failing once the server has sent nothing for 60 seconds gains a command of an IMAP watch (an EXAMINE, a UID FETCH, the DONE ending an IDLE), with the scenario "A DONE the server never completes": the watch fails as a lost connection, keeps what it knew, and is reopened after its backoff.

## REMOVED Requirements

None.
