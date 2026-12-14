---
cairn: log
change: two-level-tests
landed: 2026-12-14
---

# Two test levels, first part

The rows of cairn/changes/two-level-tests/proposal.md that no open owner question holds landed on 2026-12-14; the change stays active for the rows Q1 to Q13 hold (listed in its tasks.md).

## What landed

- Failure policies became pure decisions the unit tests call: `read_step`, `sliced`, `Silence` and `labelled` (src/app/net.rs, used by `imap::command` and `HttpHost::silenced`), `watch_end` and `retried_once` (src/imap.rs), `stream_silence` and `stream_end` (src/jmap.rs), `history_step` (src/gmail.rs), and tests of `poll::retried`, `poll::sleep` and `poll::stop`. `find_label`, `find_calendar`, `find_group`, `located`, `refreshed_alarms` and `refreshed_birthdays` were split out with their tests.
- Refusal tests build the error as the library builds it (`GmailApiError::parse` and its Calendar, People and Graph twins, io-imap's command error, io-webdav's status) instead of a loopback stub answering it.
- The D rows went, their covers checked in the sibling working trees; tests/oracle.rs and tests/common/ went, each live suite holding its own `live` module.
- `Firing::alarm`, `Firing::birthday`, `FiringQueue::len` and the `SLICE` test copy left production; the script seams narrowed to `cfg(all(test, feature = "gmail"))`.
- Inline-qualified paths in test code and the `super::` imports became `use` plus the bare name.
- One ordering change: `Resolver::summary` parses the mailbox and the UID before its one retry, so an unparsable one no longer drops the held session.

## Counts per binary

Before, default and all features: unit 213, account 14, backend_not_built 0 (8 without `imap`), docs 3, exit 8, first_run 10, help 1, watch 5, google 3, jmap 3, msgraph 3 and oracle 1 ignored. After: unit 212, oracle gone, every other binary unchanged; the unit binary lost 26 tests (U, P and D rows) and gained 25, `each_connection_resolves_the_proxy_password_again` counted in both as it moved from src/imap.rs to src/app.rs.

## Capabilities moved

- packaging: added "Two test levels".
