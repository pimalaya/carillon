---
cairn: change
id: dav-and-google-on-endpoints
status: landed
created: 2026-12-24
---

# The DAV and Google backends on endpoints

## Why

CalDAV, CardDAV, Google Calendar and Google People still built their session by hand on a host of their own (src/http.rs), beside the mail backends, which open theirs through an io-pim endpoint. The `coroutine-v2` merge waits for every network session of the family to be on endpoints (io-pim cairn/changes/the-family-on-endpoints). io-webdav, io-gcal and io-gpeople have their bindings since 2026-12-21.

## What

- src/dav.rs, src/gcal.rs, src/gpeople.rs open through `EndpointHost`, over `CaldavPimConfig`, `CarddavPimConfig`, `GcalPimConfig` and `GpeoplePimConfig`. src/http.rs goes.
- `DavPimConfig` holds either DAV binding, the poll serving both. The binding is given the server as if it were the home set: its own discovery follows redirects and fails the opening, where carillon's falls back on the server path.
- The polling loops stay: moving them onto `pim_watch` needs each library to tell its changes, which the sync will need too, so both are designed together.
