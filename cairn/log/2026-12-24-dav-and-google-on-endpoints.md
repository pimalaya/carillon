---
cairn: log
change: dav-and-google-on-endpoints
landed: 2026-12-24
---

# The DAV and Google backends on endpoints

CalDAV, CardDAV, Google Calendar and Google People open their sessions through io-pim endpoints, as the mail backends do, so every network backend does; src/http.rs went. The DAV binding is given the server as its home set, so its opening sends nothing and carillon's own discovery, with its fallback on the server path, is kept.

Compared with v1.0.0 on a local Stalwart, a calendar found by discovery and an address book under a pinned home set: items added, edited and removed, an alarm, the password rotated, the server restarted. The changes and the hooks are identical; only the count of `session-lost` during the outage varies by one, either way from one run to the next, with the moment each poll falls. `account check` on sixteen DAV and Google configurations gives the same codes and exit statuses. Two texts differ: a refused connection names every layer it went through, as the family's errors now do, and a Basic username holding a colon is refused before anything is sent, where the server answered 401. Google was reached with refused tokens only: no change was read from a real account.

Capabilities moved: packaging (*Carillon is an io-free host*).
