---
cairn: log
change: an-item-asking-for-too-much
landed: 2026-12-26
---

# An item asking for too much

Landed [an-item-asking-for-too-much](../changes/archive/an-item-asking-for-too-much/proposal.md). An event asking for endless work loses its own alarms, and nothing else is lost with it.

Each item has a million of the steps ical-rs now counts its work in, to be read and then each time its firings are listed. An ordinary one takes under 40,000. A firing costs a little of the same budget, so an event every minute fires every time and one repeating every second does not fill the queue.

Replayed with the program, on a local CalDAV server, the nineteen calendars the audit wrote against 1.0.0 and against its own first repair, each beside an ordinary event: its alarm fired once every time, in 36 MiB at most, and the watch stopped 0.1 s after a SIGTERM.

Capabilities touched: daemon.
