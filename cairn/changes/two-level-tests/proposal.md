---
cairn: change
id: two-level-tests
status: active
created: 2026-12-14
---

# Two test levels

## Why

GUIDELINES tests-002 (ruled 2026-12-14, uncommitted in .github) and the owner's rulings 1 to 9 of io-free cairn/changes/family-two-level-tests/proposal.md: unit tests live in src/, touch no network and drive a coroutine by hand; integration tests live in tests/ and run the binary against real implementations (the test accounts, a container such as Stalwart, Radicale, maddy or 3proxy, the OS with a real peer, the binary on local files). A hand-written peer (scripted network, loopback stub) is a fake and goes. Production files hold no test code. A failure policy is a pure decision (ruling 3); an application's command sequence whose order matters is an app-owned io-free coroutine unit tested by hand (ruling 6); a helper several test modules need is copied into each of them (ruling 5); integration gaps are filled (ruling 8).

Carillon, read at 44e2cfd on branch coroutine-v2 (clean tree but this change, untracked), runs 71 unit tests through fakes: loopback stubs written in the test modules of src/imap.rs, src/jmap.rs, src/dav.rs, src/http.rs and src/app/net.rs, and a scripted network compiled into the test build (src/http_script.rs, wired into `AppNet` as `AppNetHost::Script`). Its tests/ holds a fake-server oracle (tests/oracle.rs), nine live tests on the accounts and on the local Stalwart of tests/stalwart.sh, and 49 tests on local files, two of which run no production code. This change is the inventory: what each test becomes and what leaves production code. Nothing moves until the owner rules on the questions below.

This revision replaces the inventory written earlier on 2026-12-14 (categories D, U, C, P, L, B, K, rulings R1 to R11) under rulings 2, 5, 6, 8 and 9 and the hand-driver correction. Its D, U and P rows, targets and line ranges are kept; the rows whose target was a round taking its requests as closures (old R8) are now O rows (ruling 6); old L rows are I or F; old B rows are I, but two README lints that run no production code are K. No behaviour a user sees moves.

## Counts

Before (default features, which equal all features but the other two TLS providers): the unit binary runs 213 tests (src/config.rs line 904 adds one only in a build with `imap` and without `notify`); tests/ holds 59: account 14, backend_not_built 8 (run only without `imap`), docs 3, exit 8, first_run 10, help 1, watch 5, google 3, jmap 3, msgraph 3 (the nine live ones ignored by default), oracle 1 (ignored). This matches the 254 passed and 10 ignored of cairn/log/2026-12-14-the-tables-need-no-network.md.

| Category | src/ | tests/ | Total |
| --- | --- | --- | --- |
| D duplicate | 8 | 0 | 8 |
| U unit rewrite | 29 | 0 | 29 |
| H hand driver in tests/ | 0 | 0 | 0 |
| F fake module | 1 | 1 | 2 |
| C coroutine by hand | 0 | 0 | 0 |
| O orchestration | 10 | 0 | 10 |
| P policy | 23 | 0 | 23 |
| G global instrument | 0 | 0 | 0 |
| I integration | 0 | 56 | 56 |
| K keep otherwise | 0 | 2 | 2 |
| Listed | 71 | 59 | 130 |
| Pure unit, counted only | 142 | 0 | 142 |
| Total | 213 | 59 | 272 |

- D: 8 tests whose behaviour a library test covers (named per row); deleted.
- U: 29 tests of carillon's own mapping (refusal codes, lookups, href and home handling, alarm and birthday refresh), rewritten as pure unit tests of the function named.
- H: none; carillon has no hand driver in tests/.
- F: 2. `jmap::tests::a_subscription_presents_the_credential_resolved_again` (moved to integration on Stalwart, gap G4) and tests/oracle.rs (deleted).
- C: none. Carillon owns no protocol coroutine; every protocol step is a library's (io-imap, io-jmap, io-webdav, io-gmail, io-gcal, io-gpeople, io-msgraph, io-http). What it adds is mapping (U), session policy (P) and the order of its watch rounds (O).
- O: 10 tests of a JMAP, DAV or Gmail round whose request order matters, targeting the six coroutines O1 to O6 below.
- P: 23 tests of read slicing, silence, retry, watch end and stream reopening, targeting the pure decisions P1 to P9 below.
- G: none; no test installs a global allocator or logger.
- I: 56 tests: 47 run the binary on local files (config, Maildir, pimdir store, the OS refusing a closed port), 9 are live on the Google pimalaya.org and Microsoft accounts, on Fastmail and on the Stalwart container.
- K: 2 README lints of tests/docs.rs that run no production code (Q1).
- Pure unit tests in src/, kept and not listed: 142 (143 with the gated one): account/check 2, alarm 10, backend 1, birthday 11, cli 5, config 31 (+1), dav 7, error 2, firing 5, gcal 1, gmail 4, gpeople 3, hook 12, hook/command 8, imap 2, jmap 6, json_schema 6, maildir 5, msgraph 2, picture 5, pimdir 11, stream 3. Some use a temporary directory, a child process or a ceichas timer, none a socket.

Old categories mapped: D 9 became D 8 and F 1 (oracle); U 39 became U 29 and O 10; P 23 stays P 23; L 10 became I 9 and F 1; B 49 became I 47 and K 2.

## Tests

Errors in U targets are built the way the library builds them (its public constructor, or its coroutine driven by hand with the refusal's bytes), never by a shape the real path cannot produce. "Today" names what the test runs through; every loopback stub named is a fake under ruling 2.

### The pure decisions (P)

Each is a pure function a unit test covers with durations and flags as arguments, no socket, no sleep.

- P1 `app::net::read_step(shutdown: bool, left: Option<Duration>, slice: Duration) -> ReadStep`, `ReadStep::{Interrupted, Wait(Duration), TimedOut}`: what `AppNet::read` does next, `left` the time to its deadline (the asked timeout, else the view's silence, else none).
- P2 `app::net::sliced(timeout: Option<Duration>) -> bool`: a read asking a zero timeout goes to io-net-std as asked, any other is sliced.
- P3 `app::net::Silence { allowed: Option<Duration>, failed_on: Option<Duration> }` with `reset(&mut self)` (an open, a read, `forget_silence`), `timed_out(&mut self, asked: Option<Duration>)` (records the silence only when the read asked no timeout) and `silent(&self) -> Option<NetSilent>`: the bookkeeping `AppNet` holds today in two fields.
- P4 `labelled(err: anyhow::Error, silent: Option<NetSilent>) -> anyhow::Error`: the label `imap::command` and `HttpHost::silenced` both put above a failure.
- P5 `imap::watch_end(err: &anyhow::Error, shutdown: bool) -> WatchEnd`, `WatchEnd::{Stopped, Lost, Refused}`: a shutdown is a success, a lost connection (a timed-out command included) keeps `resume`, anything else drops it.
- P6 `imap::retried_once<C, T>(host: &mut Option<C>, shutdown: &AtomicBool, open: impl FnMut() -> Result<C>, fetch: impl FnMut(&mut C) -> Result<T>) -> Result<T>`: the resolver's policy, a fetch retried once on a fresh connection, the connection dropped after a failure.
- P7 `poll::retried`, `poll::sleep` and `poll::stop`: pure already, untested; unit tests with closures and a flag.
- P8 `jmap::stream_silence(ping: u64) -> Option<Duration>` and `jmap::stream_end(err: &JmapClientError, silent: bool, shutdown: bool) -> StreamEnd`, `StreamEnd::{Reopen, Stop, Fail}`: an event stream's deadline is its pings', and how a stream failure ends `subscribe` (wrapping `lost_before_head`).
- P9 `gmail::history_step(asked: Option<&str>, next_page_token: Option<String>, history_id: Option<String>, cursor: &str) -> HistoryStep`, `HistoryStep::{Next(String), Done(String), Resume}`: a page token handed back twice, or an expired cursor, resumes from now. O6 calls it at each page.

### The orchestrations (O)

Each is an io-free coroutine carillon owns beside the backend it serves, yielding the library's requests (or driving the library's coroutines) in order and taking their answers; a unit test drives it by hand, answering each yield with the reply the library's real path builds. The `Watched` methods become thin loops running them on the backend's host.

- O1 `JmapArm` (src/jmap.rs, today `Watched::arm`): resolve the collection by name or id (`Mailbox/get`, `AddressBook/get` or `Calendar/get`), read the state through a `/get` naming no id, then run O2. The state is read before the listing, so an item arriving meanwhile is reported by the first round.
- O2 `JmapBaseline` (src/jmap.rs, today `baseline` and `get_limit`): `/query` pages of `get_limit(session)` from position 0 until a page holds nothing or the total is reached; listed again, `LISTINGS` times at most, while the count misses the total; fails after.
- O3 `JmapRound` (src/jmap.rs, today `Watched::round`, `rebase`, `fetch`, `fetch_chunk`): `/changes` from the state, again while `hasMoreChanges`, each answer applied whole; created and updated ids read by `/get` in chunks of `get_limit`; on `cannotCalculateChanges`, rebase: the state, then O2, then the diff against the picture (`rebased(known: &Known, listed: &Known, domain: WatchDomain) -> (Vec<WatchEvent>, Vec<String>)`, pure).
- O4 `DavWatch` (src/dav.rs, today `Watched::arm`, `round`, `snapshot`, `rebase`): `check` the id (pure, no request on a refusal), locate the collection, then snapshot: `sync-collection` from no token drained while truncated, or a `PROPFIND` listing once the report is unsupported (listing mode kept); rebase against the picture. A round in listing mode snapshots again; otherwise `sync-collection` from the token, drained while truncated, a refused token (`valid-sync-token`) sending it to snapshot and rebase.
- O5 `DavAlarmRead` and `DavBirthdayRead` (src/dav.rs, today `read_alarms`, `read_birthdays`): `calendar-query` for VEVENT then VTODO holding a VALARM (a refused filter falls back to a query of every member), or `addressbook-query` for dated cards; when truncated, the members it left out (`left_out(known: &Known, read: &[Entry]) -> Vec<String>`, pure) read by `calendar-multiget` or `addressbook-multiget` in pages of `MULTIGET_PAGE`.
- O6 `GmailRound` (src/gmail.rs, today `Watched::round` and `history`): `history.list` from the cursor on the label, page after page while P9 says `Next` (`GMAIL_HISTORY_POLL_MAX_PAGES` at most); on `Resume` (expired cursor, listing without an end) the profile's history id becomes the cursor and nothing is reported; otherwise `messages.get` for each arrival when a hook wants its envelope, then every event reported and the cursor advanced, so a round failing part way leaves the cursor where it was.

### src/app/net.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| `a_read_waits_through_its_slices` | loopback stub `peer` | P | P1 `read_step`: `Wait(slice)` while time is left, a slice's `TimedOut` read on. |
| `a_silent_peer_fails_the_read_at_its_silence` | loopback stub `peer` | P | P1 `read_step` gives `TimedOut` at the silence; P3 `timed_out(None)` records it; `NetSilent` renders. |
| `a_read_asking_a_timeout_is_no_silence` | loopback stub `peer` | P | P3 `timed_out(Some(_))` records nothing; P1 deadline is the asked timeout. |
| `a_shutdown_interrupts_a_read_within_a_slice` | loopback stub `peer` | P | P1 `read_step(true, ..)` is `Interrupted`; no `Wait` longer than `slice`. |
| `zero_timeout_reads_wait_for_nothing` | loopback stub `peer` | P | P2 `sliced(Some(ZERO))` is false; socket half covered by io-net-std/tests/net.rs `a_zero_timeout_read_of_an_idle_stream_times_out_at_once`. |
| `a_connect_never_completed_fails_at_the_deadline` | OS listener with a full backlog `full` | D | Delete: the connect deadline is io-net-std's, carillon sets `connect_timeout`; plain TCP case has no library test (Q3). |
| `a_write_to_a_peer_not_reading_fails_at_the_deadline` | loopback stub `peer` | D | Delete; io-net-std/tests/net.rs `a_peer_not_reading_fails_a_large_write_within_the_deadline`. |
| `a_zero_timeout_read_takes_what_is_there` | loopback stub `peer` | D | Delete; io-net-std/tests/net.rs `a_zero_timeout_read_takes_what_is_there_then_blocks_again`. |

### src/http.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| `a_redirect_comes_back_unfollowed` | loopback stub `serve` | D | Delete: carillon builds `HttpLayer::default()`; io-http/tests/rfc9112.rs `redirect_301_emits_redirect_yield`. |
| `a_silence_labels_its_own_request_alone` | loopback stub `serve` | P | P3 `reset` then `silent()` is `None`; P4 `labelled(err, None)` adds no label. |

### src/imap.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| `a_watch_reopened_after_a_lost_connection_reports_what_moved_meanwhile` | loopback stub `serve` | P | P5 `watch_end` is `Lost` for a lost connection; diff covered by io-imap/tests/watch.rs `a_resumed_fallback_watch_emits_what_changed_meanwhile`; live in G1. |
| `a_mailbox_recreated_meanwhile_takes_a_new_baseline` | loopback stub `serve` | P | P5 `watch_end` is `Refused`; io-imap/tests/watch.rs `a_recreated_mailbox_never_opens_a_resumed_watch`. |
| `a_refused_authentication_never_opens_the_session` | loopback stub `refuse_auth` | D | Delete: `on_open` runs on io-imap's `Open` alone; io-imap/tests/session.rs `a_refused_authentication_reports_its_status`, io-imap/tests/watch.rs `the_watch_opens_once_its_examine_succeeds`. |
| `a_watch_refused_with_noperm_is_permission_denied` | loopback stub `refuse` | U | `imap::refusal_code` on an `ImapClientError` naming `NOPERM`, then `ErrorReport` serialized. |
| `a_refused_examine_never_opens_the_session` | loopback stub `refuse` | U | `imap::refusal_code` gives `MailboxNotFound`; never opening is io-imap/tests/watch.rs `a_refused_examine_never_opens_the_watch`. |
| `a_resolve_refused_with_overquota_is_quota_exceeded` | loopback stub `refuse` | U | `imap::refusal_code` on `Code::OverQuota`. |
| `a_resolve_the_server_never_answers_fails` | loopback stub `refuse(None)` | P | P1 `read_step` at the silence, P4 `labelled`. |
| `a_failed_resolve_drops_its_session` | loopback stub `refuse` | P | P6 `retried_once` leaves `host` `None` after a failure. |
| `an_interrupted_idle_returns_within_a_slice` | loopback stub `idling` | P | P1 `read_step(true, ..)`, P5 `watch_end(_, true)` is `Stopped`; io-imap/tests/watch.rs `an_interruption_while_idling_ends_the_watch`. |
| `a_shutdown_ends_a_polling_watch_asleep` | loopback stub `idling` | P | P7 `poll::sleep` returns false once `poll::stop` rang; io-imap/tests/watch.rs `an_interrupted_polling_sleep_ends_the_watch`. |
| `a_mailbox_at_modseq_zero_reports_its_first_arrival` | loopback stub `idle_server` | D | Delete; io-imap/tests/watch.rs `a_mailbox_at_modseq_zero_is_re_read_until_it_names_a_resync_point`. |
| `a_done_the_server_never_completes_fails_the_watch` | inline loopback stub | P | P1 `read_step` at the silence, P5 `watch_end` is `Lost` for a timed-out read. |
| `a_silence_labels_its_own_command_alone` | inline loopback stub | P | P3 `reset`, P4 `labelled`. |
| `a_second_arrival_is_reported_after_a_silent_resolver` | loopback stubs `idling` and `refuse(None)` | P | P1 and P6; the watch reading on is Q10. |
| `each_connection_resolves_the_proxy_password_again` | OS (closed port 127.0.0.1:1) and a shell command | P | P6 opens twice; a unit test of `AppView::new` (src/app.rs) runs the password command once per call (a process, no socket); the proxy half live in G5. |
| `a_scram_session_sends_a_drawn_nonce` | loopback stub `scram` | D | Delete; io-imap/tests/client.rs `an_empty_scram_nonce_is_drawn_from_the_random_module` (Q4). |

### src/jmap.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| `a_session_refused_with_403_or_429_carries_its_code` | loopback stub `refused` | U | `jmap::refusal_code` on `JmapClientError::SessionGet(JmapSessionGetError::HttpStatus(_))`. |
| `a_round_retried_presents_the_credential_resolved_again` | fake server `Mock` (`expired`) | P | P7 `poll::retried` with a counted `open`; the fresh credential live in G4. |
| `a_subscription_presents_the_credential_resolved_again` | fake server `Mock` (`expired`) | F | Move to integration: a rotated app password on the Stalwart container (G4); delete here. |
| `a_baseline_reads_every_page_the_server_answers` | fake server `Mock` (`opened`) | O | O2 `JmapBaseline` driven by hand: pages capped at `maxObjectsInGet`, every page read. |
| `an_arrival_while_the_baseline_is_listed_is_reported` | fake server `Mock` (`opened`) | O | O1 `JmapArm` (state before listing) then O3 `JmapRound` reporting the arrival. |
| `a_listing_short_of_its_total_is_read_again` | fake server `Mock` (`opened`) | O | O2 `JmapBaseline`: a listing short of its total yields a second `/query` from position 0. |
| `an_event_stream_missing_its_pings_is_opened_again` | fake server `Mock` (`opened`) | P | P8 `stream_silence(1)` is 3 s; `stream_end(_, true, false)` is `Reopen`. |
| `a_request_the_server_never_answers_fails` | fake server `Mock` (`opened`) | P | P1 and P4. |
| `a_stream_lost_before_its_head_is_opened_again` | fake server `Mock` (`opened`) | P | P8 `stream_end` is `Reopen` for `lost_before_head`; the error split is io-jmap/tests/client.rs `http_send_error_tells_the_network_from_a_refusal`. |
| `a_stream_pinging_slower_than_a_request_stays_open` | fake server `Mock` (`opened`) | P | P8 `stream_silence(ping)` is `ping * PINGS_MISSED`, `None` for 0. |
| `changes_it_cannot_calculate_are_read_from_a_listing` | fake server `Mock` (`opened`) | O | O3 `JmapRound`: `cannotCalculateChanges` yields the state `/get`, then O2, then the diff (`rebased`, with its own U tests). |
| `a_round_reads_every_page_of_changes` | fake server `Mock` (`opened`) | O | O3 `JmapRound`: a `/changes` answering `hasMoreChanges` yields a second `/changes` from the new state. |
| `a_round_reads_more_changes_than_one_get_takes` | fake server `Mock` (`opened`) | O | O3 `JmapRound`: created ids yielded in `/get` chunks of `get_limit`. |

### src/dav.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| `a_collection_id_naming_no_collection_sends_nothing` | loopback fake `fake::start` | U | `check(home, id)` for each id, coded per home; that nothing is sent is O4's first step. |
| `a_calendar_named_by_its_id_is_watched_by_listing` | loopback fake `fake::start` | O | O4 `DavWatch`: an unsupported `sync-collection` yields a `PROPFIND` listing, later rounds list again; `is_unsupported_report` on `WebdavSyncCollectionError::UnsupportedReport`; diff covered by `a_full_enumeration_reports_what_differs`; discovery io-webdav/tests/rfc5397.rs `discovery_resolves_the_principal_href`. |
| `an_alarm_follows_a_member_whose_href_holds_an_escape` | loopback fake `fake::holding` | U | `resource(href)` and `refreshed(book: &mut AlarmBook, named: &[(String, &str, bool)], entries: &[Entry])` split out of `refresh_alarms`. |
| `a_truncated_alarm_query_reads_the_members_it_left_out` | loopback fake `fake::holding` | O | O5 `DavAlarmRead`: a truncated `calendar-query` yields a `calendar-multiget` of what `left_out` names; truncation flag io-webdav/tests/rfc4791.rs `enum_items_flags_a_truncated_listing`. |
| `a_birthday_follows_a_card_edited_and_removed` | loopback fake `fake::holding` | U | The `refreshed` split of `refresh_birthdays` over a `BirthdayBook`. |
| `a_truncated_addressbook_query_reads_the_cards_it_left_out` | loopback fake `fake::holding` | O | O5 `DavBirthdayRead`: a truncated `addressbook-query` yields an `addressbook-multiget`; io-webdav/tests/rfc6352.rs `list_cards_flags_a_truncated_result`. |
| `a_request_the_server_never_answers_fails` | loopback stub `silent` | P | P1 and P4. |
| `a_bare_403_is_permission_denied` | loopback fake `fake::refusing` | U | `refusal_code` on `WebdavSendError::HttpStatus { status: 403, body: "" }`, also wrapped in `WebdavSyncCollectionError::Send`. |
| `a_403_naming_need_privileges_is_permission_denied` | loopback fake `fake::refusing` | U | `refusal_code` with the `need-privileges` body. |
| `a_403_naming_another_precondition_carries_no_code` | loopback fake `fake::refusing` | U | `refusal_code` with a `DAV:error` body, `None`. |
| `a_507_is_quota_exceeded` | loopback fake `fake::refusing` | U | `refusal_code` on 507. |
| `a_404_on_the_collection_is_its_domain_not_found` | loopback fake `fake::refusing` | U | `missing(err, home, "/work/")` per home, coded and named. |
| `a_401_without_auth_names_the_missing_auth` | loopback fake `fake::refusing` | U | `unauthenticated(err, &DavAuthConfig::None)` and with `Basic`. |
| `a_pinned_home_skips_discovery` | loopback fake `fake::start` | U | `located(pinned: Option<&Url>, base: &Url, collection: &str) -> Option<String>` (`None` asks for discovery) split out of `locate`. |
| `an_href_on_another_origin_is_asked_of_the_server` | loopback fake `fake::start` | U | `href_path("http://127.0.0.1:1/cal/alice/work/a.ics")` is the path. |

### Vendor APIs: src/gmail.rs, src/gcal.rs, src/gpeople.rs, src/msgraph.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| gmail `a_watch_left_a_cursor_reads_what_moved_since` | fake network `http_script::Script` | O | O6 `GmailRound` from the cursor left; `events` already covered by `the_watched_label_moving_is_an_arrival_or_a_removal`. |
| gmail `a_history_listing_without_an_end_resumes_from_now` | fake network `http_script::Script` | P | P9 `history_step` is `Resume` on a repeated page token. |
| gmail `a_403_for_missing_scopes_is_permission_denied` | fake network `http_script::Script` | U | `error::google_code` over a `GoogleAnswer` with reason `insufficientPermissions`; io-gmail/tests/coroutines.rs `tells_rate_limits_from_daily_quota`. |
| gmail `a_429_or_a_403_naming_a_rate_limit_is_rate_limited` | fake network `http_script::Script` | U | `google_code` on 429, and 403 with `userRateLimitExceeded`. |
| gmail `a_label_the_account_lacks_is_mailbox_not_found` | fake network `http_script::Script` | U | `find_label(labels: Vec<GmailLabel>, name: &str) -> Result<String>` split out of `resolve_label`. |
| gcal `a_403_refusing_the_calendar_is_permission_denied` | fake network `http_script::Script` | U | `google_code` with reason `forbidden`. |
| gcal `a_429_or_a_403_naming_a_rate_limit_is_rate_limited` | fake network `http_script::Script` | U | `google_code` on 429, and 403 with `quotaExceeded`. |
| gcal `a_calendar_the_account_lacks_is_calendar_not_found` | fake network `http_script::Script` | U | `find_calendar` split out of `resolve_calendar`. |
| gpeople `a_403_refusing_the_contacts_is_permission_denied` | fake network `http_script::Script` | U | `google_code` with detail reason `ACCESS_TOKEN_SCOPE_INSUFFICIENT`. |
| gpeople `a_429_or_a_403_naming_a_rate_limit_is_rate_limited` | fake network `http_script::Script` | U | `google_code` with detail reason `RATE_LIMIT_EXCEEDED`; io-gpeople/tests/coroutines.rs `rate_limits_are_told_by_their_codes`. |
| gpeople `a_group_the_account_lacks_is_addressbook_not_found` | fake network `http_script::Script` | U | `find_group` split out of `resolve_group`. |
| msgraph `a_403_is_permission_denied_unless_it_names_the_quota` | fake network `http_script::Script` | U | `refusal_code` on `MsgraphSendError::Api` with `ErrorAccessDenied`, then `ErrorQuotaExceeded`. |
| msgraph `a_507_is_quota_exceeded` | fake network `http_script::Script` | U | `refusal_code` on 507. |
| msgraph `a_429_is_rate_limited` | fake network `http_script::Script` | U | `refusal_code` on 429. |
| msgraph `a_404_carries_no_code` | fake network `http_script::Script` | U | `refusal_code` on 404, `None`. |
| msgraph `a_folder_graph_does_not_know_is_mailbox_not_found` | fake network `http_script::Script` | U | `not_found(Message, "mail folder", "Archive", err)` for 404, 400 and 403. |
| msgraph `every_delta_page_asks_for_a_thousand_items` | fake network `http_script::Script` | D | Delete: carillon passes `Some(DELTA_PAGE)` on both calls; io-msgraph/tests/coroutines.rs `message_delta_prefers_page_size_on_first_and_next_requests`, `contact_and_event_delta_prefer_page_size_when_asked`. |

### tests/ live suites: tests/google.rs, tests/jmap.rs, tests/msgraph.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| google `a_gmail_label_fires_its_hooks` | account Google pimalaya.org (Gmail) | I | Keep. |
| google `a_google_calendar_fires_its_hooks` | account Google pimalaya.org (Calendar) | I | Keep. |
| google `a_google_contact_group_fires_its_hooks` | account Google pimalaya.org (People) | I | Keep. |
| jmap `stalwart_mail_contacts_and_calendar_fire_their_hooks` | container Stalwart (tests/stalwart.sh) | I | Keep; G4 adds the rotation beside it. |
| jmap `stalwart_mail_is_pushed` | container Stalwart | I | Keep. |
| jmap `fastmail_mail_is_pushed` | account Fastmail | I | Keep. |
| msgraph `a_graph_mail_folder_fires_its_hooks` | account Microsoft | I | Keep. |
| msgraph `a_graph_contact_folder_fires_its_hooks` | account Microsoft | I | Keep. |
| msgraph `a_graph_calendar_fires_its_hooks` | account Microsoft | I | Keep. |

The three suites share tests/common/mod.rs (387 lines: `app`, `Live`, `tag`, `Watcher`, `with_cleanup`, `google_token`, `msgraph_user`, `msgraph_token`, `message`). It is a real helper, no fake, but shared across test binaries: ruling 5 copies into each module what it uses (google: `app`, `Live`, `tag`, `Watcher`, `with_cleanup`, `google_token`, `message`; jmap: `app`, `Live`, `tag`, `Watcher`, `with_cleanup`; msgraph: those five and `msgraph_token`, `msgraph_user`, `message`), then tests/common/ goes. Not counted as a seam.

### tests/oracle.rs

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| `oracle` | loopback fakes `imap_serve`, `jmap_serve`, `dav_serve` (ignored) | F | Delete: a one-off comparison of two binaries for the coroutine-v2 port, over hand-written IMAP, JMAP and DAV servers; what it recorded is covered by the U, O and P targets and by gaps G1 to G3. Its `include_str!` of cairn/changes/archive/coroutine-v2/oracle/routes.json goes with it; the archived tools stay as history. |

### tests/ on local files

All run the binary (`CARGO_BIN_EXE_carillon`) on a temporary configuration, a local Maildir or pimdir store, or none: I, kept as they are.

| Test | Today | Cat | Target |
| --- | --- | --- | --- |
| account `a_name_no_account_carries_is_account_missing` | binary on local files | I | Keep. |
| account `default_names_the_account_called_default_not_the_one_marked` | binary on local files | I | Keep. |
| account `an_account_called_default_is_taken_by_its_name` | binary on local files | I | Keep. |
| account `no_account_marked_default_is_account_default_missing` | binary on local files | I | Keep. |
| account `several_accounts_marked_default_are_account_default_several` | binary on local files | I | Keep. |
| account `account_list_prints_every_account_and_its_backends` | binary on local files | I | Keep. |
| account `account_list_prints_the_familys_columns` | binary on local files | I | Keep. |
| account `account_list_takes_no_account` | binary on local files | I | Keep. |
| account `check_runs_account_check_unlisted` | binary on local files | I | Keep. |
| account `the_account_abouts_are_the_familys` | binary, help text | I | Keep. |
| account `a_pinned_backend_the_account_lacks_is_capability_missing` | binary on local files | I | Keep. |
| account `a_check_row_names_the_tls_its_backend_inherited` | binary, OS refusing the closed port 127.0.0.1:1 | I | Keep (Q2). |
| account `a_maildir_check_fails_on_a_root_that_is_no_maildir` | binary on a local Maildir | I | Keep. |
| account `a_maildir_check_codes_a_missing_mailbox` | binary on a local Maildir | I | Keep. |
| backend_not_built `a_check_reaching_it_fails_its_row_naming_the_feature` | binary without `imap` | I | Keep. |
| backend_not_built `a_dav_check_names_the_feature_of_its_block` | binary without `imap` | I | Keep. |
| backend_not_built `a_listing_names_it_not_built` | binary without `imap` | I | Keep. |
| backend_not_built `a_backend_pinned_away_from_it_leaves_it_unread` | binary without `imap` | I | Keep. |
| backend_not_built `a_misspelt_backend_is_still_refused` | binary without `imap` | I | Keep. |
| backend_not_built `a_malformed_tls_or_proxy_table_is_still_refused` | binary without `imap` | I | Keep. |
| backend_not_built `a_watch_over_every_account_loses_that_account_alone` | binary on a local Maildir, SIGINT | I | Keep. |
| backend_not_built `a_watch_with_nothing_left_fails_backend_not_built` | binary without `imap` | I | Keep. |
| docs `the_readme_features_are_eight_short_bullets_at_most` | reads README.md, no production code | K | README contract of the family (Q1). |
| docs `the_readme_sections_follow_the_cli_order` | reads README.md, no production code | K | Same (Q1). |
| docs `the_readme_header_block_prints_what_it_shows` | binary on a local Maildir, SIGINT | I | Keep. |
| exit `a_refused_command_line_under_json_prints_the_usage_failure_object` | binary, usage error | I | Keep. |
| exit `a_refused_command_line_without_json_is_clap_rendering_on_stderr` | binary, usage error | I | Keep. |
| exit `a_failed_check_prints_its_report_and_exits_3` | binary, missing Maildir | I | Keep. |
| exit `a_failed_check_in_text_prints_its_report_alone_and_exits_3` | binary, missing Maildir | I | Keep. |
| exit `a_check_over_a_store_of_a_draft_is_coded_store_version` | binary on a local pimdir store | I | Keep. |
| exit `a_check_over_a_store_a_later_reader_reads_asks_to_upgrade_carillon` | binary on a local pimdir store | I | Keep. |
| exit `a_check_over_a_later_store_carillon_reads_passes` | binary on a local pimdir store | I | Keep. |
| exit `a_standard_command_with_no_argument_is_refused_by_clap` | binary, usage error | I | Keep. |
| first_run `a_bare_invocation_prints_the_help_when_a_configuration_exists` | binary on local files | I | Keep. |
| first_run `a_bare_invocation_without_a_configuration_names_the_path_and_the_sample` | binary, no config | I | Keep. |
| first_run `a_bare_invocation_prints_the_help_over_a_broken_configuration` | binary on local files | I | Keep. |
| first_run `a_command_without_configuration_names_the_given_path_and_the_sample` | binary, no config | I | Keep. |
| first_run `a_command_without_configuration_names_the_default_path` | binary, no config | I | Keep. |
| first_run `a_json_caller_gets_the_missing_configuration_as_the_failure_object` | binary, no config | I | Keep. |
| first_run `a_broken_configuration_is_an_error_rather_than_absent` | binary on local files | I | Keep. |
| first_run `the_configure_command_is_gone` | binary, usage error | I | Keep. |
| first_run `a_config_path_holding_a_colon_stays_whole` | binary on local files | I | Keep. |
| first_run `the_former_config_variable_is_not_read` | binary on local files | I | Keep. |
| help `the_help_is_printed_as_written` | binary, help output | I | Keep. |
| watch `a_json_watch_prints_events_then_one_result_on_sigint` | binary on a local Maildir, SIGINT | I | Keep. |
| watch `a_text_watch_streams_its_events_to_a_pipe` | binary on a local Maildir | I | Keep. |
| watch `a_hook_printing_to_stdout_reaches_stderr` | binary on a local Maildir, a command hook | I | Keep. |
| watch `a_slow_hook_holds_neither_the_watch_nor_its_shutdown` | binary on a local Maildir | I | Keep. |
| watch `a_session_that_cannot_open_is_lost_and_never_opened` | binary, a missing mailbox | I | Keep. |

## Test-only code in production files

| File | Lines | Count | What removing it needs |
| --- | --- | --- | --- |
| src/http_script.rs | 1-151 | 151 | `Script`, `app`, `json`, `OK`: a network answering canned HTTP responses under `cfg(all(test, api))`, a fake host module. The 17 tests on it rewritten (U 14, P 1, O 1) or deleted (D 1), then the file deleted. |
| src/main.rs | 107-108 | 2 | `mod http_script;` under `cfg(all(test, api))`: goes with the file. |
| src/app/net.rs | 40-41 | 2 | `use crate::http_script::Script;`: goes with the file. |
| src/app/net.rs | 48, 51-54 | 5 | `SILENCE` test copy (2 s) and the `cfg(not(test))` on the real one (60 s): the silence tests rewritten as P1, P3, P4, which take durations as arguments. |
| src/app/net.rs | 58, 60-62 | 4 | `SLICE` test copy (100 ms) and the `cfg(not(test))` on the real one (1 s): P1 takes the slice. |
| src/app/net.rs | 93-97 | 5 | `AppNet::script`: goes with the file. |
| src/app/net.rs | 131-132, 166-169, 180-181, 206-207, 234-236 | 13 | The `Script` arms of `read`, `serve` and `front`, and the `AppNetHost::Script` variant: go with the file; `AppNetHost` (230-237, 8 lines) then holds `Std` alone and folds into a `host: NetHostStd` field. |
| src/firing.rs | 113-121 | 9 | `Firing::alarm` under `cfg(all(test, alarm))`: the tests of src/alarm.rs and src/pimdir.rs match `Firing::Alarm` (a public variant) in a helper of their own test module. |
| src/firing.rs | 123-131 | 9 | `Firing::birthday` under `cfg(all(test, birthday))`: the tests of src/firing.rs match `Firing::Birthday`. |
| src/firing.rs | 291-295 | 5 | `FiringQueue::len`: src/firing.rs tests read the private `queue` (same module); src/alarm.rs `a_firing_beyond_the_horizon_is_queued_once_reached` asserts through `pass` at the trigger instead, or moves into src/firing.rs. |
| src/firing.rs | 328-337 | 10 | `FiringShared::triggers`: a helper in each test module needing it, reading the book through `FiringShared::update` (Q5, ruling 5 copies); its callers in src/dav.rs go with their tests. |

Total: 215 lines under `cfg(test)` in four production files, plus the 8-line `AppNetHost` enum that exists only to hold the scripted variant.

Fakes inside the test modules of src/ (allowed in place, barred by ruling 2 as peers; deleted with the tests they serve, line ranges at 44e2cfd, about 1065 lines): src/imap.rs 519-580 (`serve`, `session`), 642-742 (`refuse_auth`, `refuse`), 808-887 (`idling`, `idle_server`), 1178-1217 (`scram`) and the inline servers of `a_done_the_server_never_completes_fails_the_watch` and `a_silence_labels_its_own_command_alone`; src/jmap.rs 1387-1416 (`refused`) and 1435-1769 (`Mock`, `serve`, `answer`, `session`, `on_mock`, `opened`, `expired`); src/dav.rs 1799-2042 (`mod fake`, `client`), 2403-2417 (`silent`), 2436-2447 (`refused`); src/http.rs 62-85 (`serve`); src/app/net.rs 260-309 (`peer`, `view`, `endpoint`, `read_once`) and 402-427 (`full`, an OS listener with its backlog shrunk by `libc::listen`).

## Fakes in tests/

| File | Lines | Stands in for | Fate |
| --- | --- | --- | --- |
| tests/oracle.rs | 1-1238 (servers 240-722: `closed_port`, `ImapScript`, `imap_serve`, `imap_session`, `JmapScript`, `jmap_serve`, `http_request`, `http_response`, `jmap_session`, `jmap_session_document`, `DavScript`, `dav_serve`, `dav_session`) | IMAP, JMAP and DAV servers on loopback, scripted by request count | Deleted with its one test. |

tests/common/mod.rs (387 lines) is no fake: it mints real tokens and runs the real binary; it is copied per module (ruling 5). tests/stalwart.sh provisions a real Stalwart container (JMAP on host port 8082) and stays.

## Integration gaps

Behaviour no test covers against a real implementation once the fakes go (ruling 8), and what would cover it. The live suites stay ignored by default and run by CI as tests/jmap.rs does today.

- G1 IMAP watch, a new tests/imap.rs on the Stalwart container (tests/stalwart.sh mapping its IMAP listener, 143 or 993, to a free host port beside 8082, and provisioning the same user): an arrival, a flag change under the shared names, a removal through IDLE; the polling fallback where the configuration asks for it; a mailbox missing (`MailboxNotFound`); the resolver reading an envelope with encoded words; a connection lost meanwhile (the container restarted) reopening with `resume` and reporting what moved. Optionally on the Fastmail account (credentialed) for a provider's IMAP. maddy would serve as well if Stalwart's IMAP lacks CONDSTORE or QRESYNC.
- G2 CalDAV watch, a new tests/dav.rs on the Stalwart container (its CalDAV under the same HTTP port) and on a Radicale container: a calendar named by id, an event created, edited and removed reported through `sync-collection`, a refused sync token sending the watch to enumerate again (where the server can be made to refuse it), alarm hooks firing from a VALARM read by O5, a missing calendar coded `CalendarNotFound`, a 401 without auth.
- G3 CardDAV watch, in tests/dav.rs on Stalwart and Radicale: an addressbook, a card added, edited and removed, birthday hooks moving with the card.
- G4 JMAP credential resolved per connection (daemon spec, "A token rotated while a JMAP session holds it"), in tests/jmap.rs on Stalwart: a token command printing a second app password once the first is revoked, for polling (`rounds`) and push (`subscribe`); replaces the F row of src/jmap.rs.
- G5 Proxy password per connection (daemon spec, "A proxy password for each connection"), on a 3proxy container with an authenticated proxy in front of the Stalwart IMAP: the password command runs once per connection (counted in a file), the watch and its resolver each opening one; replaces the network half of `each_connection_resolves_the_proxy_password_again`.
- G6 JMAP contacts and calendar on a provider: tests/jmap.rs covers them on Stalwart alone; add Fastmail contacts and calendar polling beside `fastmail_mail_is_pushed`.

Left to unit tests alone, no real server provoking them on demand (Q11, Q13): a server never answering (P1, P4), `cannotCalculateChanges`, a DAV server without `sync-collection`, Gmail's expired cursor, the vendor refusal codes 403, 429 and 507.

## Questions for the owner

1. tests/docs.rs `the_readme_features_are_eight_short_bullets_at_most` and `the_readme_sections_follow_the_cli_order` read README.md and run no production code: keep them as K (a README contract of the family), move them to a CI lint, or delete them (ruling 4)?
2. tests/account.rs `a_check_row_names_the_tls_its_backend_inherited` connects to the closed port 127.0.0.1:1 and prints the failed row: the kernel refusing is counted as the OS, a real peer (I). Confirm.
3. src/app/net.rs `a_connect_never_completed_fails_at_the_deadline`: io-net-std has a TLS connect deadline test (io-net-std/tests/net.rs `a_silent_tls_server_fails_the_connect_within_the_deadline`) but none for a plain TCP connect whose SYN is dropped. Move this test into io-net-std (as an OS integration test over a full backlog), or drop it?
4. src/imap.rs `a_scram_session_sends_a_drawn_nonce`: io-imap covers the nonce; carillon's part is the catalogue line `random: io_random_std`. D holds if a catalogue missing the module fails to build an IMAP app; if it fails at run time instead, that line is uncovered. Accept D?
5. `FiringShared::triggers` replaced by a test helper reading the book through `FiringShared::update` needs `FiringBook::firings` (private) reachable: make it `pub(crate)`, or let the helper call `AlarmBook::firings` and `BirthdayBook::firings` and sort itself?
6. src/hook/command.rs's 8 tests spawn shells and wait on the wall clock (two failed under load on 2026-12-14). Process I/O is not network, so they are counted as pure unit tests; the reaper's timeout and grace could become a pure `reap_action(elapsed, timeout, grace) -> Reap` (a P decision) with one process-level test left. Does tests-002 ask it?
7. The D rows name library tests as they stand on 2026-12-14 (io-imap, io-jmap, io-webdav, io-gmail, io-gpeople, io-msgraph, io-http on coroutine-v2, io-net-std on master), most in their own tests/ through hand drivers whose place is the family's Q6. A covering test that moves must keep its behaviour, or the carillon test it replaced comes back as U or O. Agreed?
8. O granularity: one coroutine per sequence as named (O1 to O6), or one per backend watch (arm and round together)? And the Google Calendar, People and Graph rounds (`Watched::round` in src/gcal.rs, src/gpeople.rs, src/msgraph.rs, paging with a sync or delta token) have no failing-path test today: turn them into coroutines too for one shape across backends, or leave them until a test needs them?
9. O5, the truncated DAV query filled by a multiget: a coroutine (as proposed), or a pure `left_out` (U) with the loop left to code reading?
10. An IMAP resolver failing inside `on_event` holds the watch no longer than its silence: P1 and P6 cover the parts, the watch reading on after it is left to code reading (no real server goes silent on demand). Accept?
11. The DAV listing fallback (`PROPFIND` when `sync-collection` is unsupported, O4) has no real server among the family's containers: Stalwart and Radicale both implement the report. Unit only, or a container without it?
12. G1: the Stalwart container alone, or also Fastmail's IMAP (and Gmail's over XOAUTH2 on pimalaya.org) for providers' IMAP?
13. Refusal codes and failures no account or container provokes on demand (Google and Graph 403, 429, 507, JMAP 403 and 429, Gmail's expired cursor, `cannotCalculateChanges`) stay covered by U, P and O tests alone. Accept?
