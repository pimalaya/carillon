---
cairn: log
change: the-envelope-is-read-where-the-watch-looks
landed: 2026-12-26
---

# The envelope is read where the watch looks

The audit before the merge named an IMAP mailbox by its role: the watch resolved it on the listing, then the envelope of each message was asked of a mailbox of that very name, which does not exist, so the hook fired with an empty sender and subject. Both now resolve the name the same way.

Capabilities touched: daemon.
