---
cairn: tasks
change: two-level-tests
---

# Tasks

Each step keeps the gates green and records the test counts per binary before and after, every test that goes pointing at its row in proposal.md. A new unit test must fail against the old code, or against the decision or coroutine mutated, before it counts. Errors are built as the library builds them. No production behaviour changes to fit a test.

The run of 2026-12-14 did every row no open question of proposal.md holds; the rows Q1 to Q13 hold stay as they are, listed under "Held" below.

- [ ] T0. Owner answers to Q1 to Q13 of proposal.md, written into this file before any code moves.
- [x] T1. Pure rewrites and deletions, src/imap.rs, src/msgraph.rs, src/gmail.rs, src/gcal.rs, src/gpeople.rs, src/jmap.rs, src/dav.rs: `refusal_code` tests (IMAP `NOPERM`, `NONEXISTENT`, `OVERQUOTA`, the first through `ErrorReport`; JMAP 403 and 429; DAV 403 bare, `need-privileges`, another precondition, 507; Graph 403, 507, 429, 404), `error::google_code` over `GoogleAnswer` values, `msgraph::not_found`, `dav::missing`, `dav::unauthenticated`, `dav::check`, `href_path`, `resource`; split `find_label`, `find_calendar`, `find_group`, `located` and the `refreshed` helpers of `refresh_alarms` and `refresh_birthdays`, each with its tests (29 U rows). Delete the 8 D rows (app/net 3, http 1, imap 3, msgraph 1), checking each covering library test still exists and still pins the behaviour (Q7). `find_group` takes one listing page, `resolve_group` still pages, `missing_group` building its failure.
- [x] T2. P decisions: P1 `read_step`, P2 `sliced`, P3 `Silence`, P4 `labelled` in src/app/net.rs (used by `imap::command` and `HttpHost::silenced`); P5 `watch_end`, P6 `retried_once` in src/imap.rs (used by `Resolver::summary`); P7 tests of `poll::retried`, `poll::sleep`, `poll::stop` in src/poll.rs; P8 `stream_silence`, `stream_end` in src/jmap.rs; P9 `history_step` in src/gmail.rs; a unit test of `AppView::new` running a proxy password command once per call (src/app.rs). Delete the 23 P rows' fake-driven tests. `Resolver::summary` now parses the mailbox and the UID before `retried_once`, so an unparsable one fails without dropping the held session (a server never sends one).
- [ ] T3. O coroutines, each an io-free coroutine in the backend's file, unit tested by hand, the `Watched` methods becoming loops running them: O1 `JmapArm`, O2 `JmapBaseline`, O3 `JmapRound` with the pure `rebased` (src/jmap.rs); O4 `DavWatch`, O5 `DavAlarmRead` and `DavBirthdayRead` with the pure `left_out` (src/dav.rs); O6 `GmailRound` (src/gmail.rs). Per Q8, the Google Calendar, People and Graph rounds too or not. Delete the 10 O rows' fake-driven tests. Held by Q8, Q9 and Q11.
- [ ] T4. Fakes removed from the test modules of src/: src/imap.rs `serve`, `session`, `refuse_auth`, `refuse`, `idling`, `idle_server`, `scram` and the two inline servers; src/jmap.rs `refused`, `Mock` and its helpers; src/dav.rs `mod fake`, `client`, `silent`, `refused`; src/http.rs `serve`; src/app/net.rs `peer`, `view`, `endpoint`, `read_once`, `full`. Check: `grep -rn TcpListener src` finds nothing. Done but for the fakes held rows use: src/imap.rs `refuse`, `idling`, `idle_server`, `within`, `scram` (Q4, Q10); src/jmap.rs `Mock` (O rows, F row); src/dav.rs `fake::start` and `holding` (O rows); src/app/net.rs `view`, `endpoint`, `full` (Q3).
- [ ] T5. Fakes removed from tests/: delete tests/oracle.rs (F, with its `include_str!` of the archived routes.json; the archive stays), done. Delete `jmap::tests::a_subscription_presents_the_credential_resolved_again` (F) once G4 covers it: held with G4.
- [ ] T6. Seams removed from production: src/http_script.rs, its `mod` line in src/main.rs, the `Script` import, arms, constructor and variant of src/app/net.rs, folding `AppNetHost` into a `host: NetHostStd` field; the `SILENCE` and `SLICE` test copies and their `cfg(not(test))` lines; src/firing.rs `Firing::alarm`, `Firing::birthday`, `FiringQueue::len`, `FiringShared::triggers`, their callers moved to a helper copied into each test module that needs it (ruling 5, Q5). Check: `grep -rnE 'cfg\((all\()?(not\()?test' src` finds test modules alone. Done: the `SLICE` copy, `Firing::alarm`, `Firing::birthday`, `FiringQueue::len`; the script seams narrowed to `cfg(all(test, feature = "gmail"))`, the one O row left on them. Held: http_script.rs and its `Script` seams (O6, Q8), the `SILENCE` copy (Q10), `FiringShared::triggers` (Q5).
- [x] T7. Ruling 5 in tests/: copy into tests/google.rs, tests/jmap.rs and tests/msgraph.rs the parts of tests/common/mod.rs each uses (google: `app`, `Live`, `tag`, `Watcher`, `with_cleanup`, `google_token`, `message`; jmap: `app`, `Live`, `tag`, `Watcher`, `with_cleanup`; msgraph: those five, `msgraph_token`, `msgraph_user`, `message`), then delete tests/common/. Each suite holds them in its own `live` module.
- [ ] T8. Integration gaps, ignored by default and run by CI beside tests/jmap.rs: extend tests/stalwart.sh (IMAP listener mapped to a free host port, the user's calendar and addressbook); G1 tests/imap.rs on Stalwart (and Fastmail per Q12); G2 and G3 tests/dav.rs on Stalwart and a Radicale container; G4 credential rotation in tests/jmap.rs; G5 a 3proxy container in front of Stalwart's IMAP; G6 Fastmail contacts and calendar in tests/jmap.rs. Add the containers to .github/workflows/tests.yml. Not started: no container image is cached on the machine the run of 2026-12-14 used, and a suite written without a run risks a red CI.
- [x] T9. Gate: `cargo fmt --check`; `cargo clippy --all-targets --all-features -- -D warnings` and the `features` job's sets; `cargo test` by default, with `--all-features` and with `--no-default-features --features rustls-ring,maildir`, counts per binary before (unit 213, account 14, backend_not_built 8 without `imap`, docs 3, exit 8, first_run 10, help 1, watch 5, google 3, jmap 3, msgraph 3 ignored, oracle 1 ignored) and after (unit 212, oracle gone, every other binary unchanged), each difference pointing at its row; `cargo deny check`; cairn/verify.sh.
- [ ] T10. Fold into cairn/spec/packaging.md (the two test levels, the live suites and their containers) and cairn/spec/daemon.md where a scenario names its test; log cairn/log/<date>-two-level-tests.md with the counts per binary before and after; set `status: landed`, archive, cairn/verify.sh. Folded and logged for what landed (cairn/log/2026-12-14-two-level-tests.md, no daemon.md scenario names a test); landing and archiving wait on the held rows.

## D covers

Each deleted D row and the library test, in the sibling working tree, that pins its behaviour:

- src/app/net.rs `a_write_to_a_peer_not_reading_fails_at_the_deadline`: io-net-std tests/net.rs `a_peer_not_reading_fails_a_large_write_within_the_deadline`.
- src/app/net.rs `a_zero_timeout_read_takes_what_is_there`: io-net-std tests/net.rs `a_zero_timeout_read_takes_what_is_there_then_blocks_again`.
- src/http.rs `a_redirect_comes_back_unfollowed`: io-http tests/layer.rs `redirect_comes_back_as_its_response` (the row's `redirect_301_emits_redirect_yield` is gone from io-http).
- src/imap.rs `a_refused_authentication_never_opens_the_session`: io-imap tests/session.rs `a_refused_authentication_reports_its_status`, tests/watch.rs `the_watch_opens_once_its_examine_succeeds`.
- src/imap.rs `a_mailbox_at_modseq_zero_reports_its_first_arrival`: io-imap tests/watch.rs `a_mailbox_at_modseq_zero_is_re_read_until_it_names_a_resync_point`.
- src/msgraph.rs `every_delta_page_asks_for_a_thousand_items`: io-msgraph tests/coroutines.rs `message_delta_prefers_page_size_on_first_and_next_requests`, `contact_and_event_delta_prefer_page_size_when_asked`.

The P row `zero_timeout_reads_wait_for_nothing` keeps its socket half in io-net-std tests/net.rs `a_zero_timeout_read_of_an_idle_stream_times_out_at_once`.

## Held

Rows left as they were, each bound to an open question of proposal.md:

- Q1, Q2: the K rows of tests/docs.rs and the account TLS row.
- Q3: src/app/net.rs `a_connect_never_completed_fails_at_the_deadline`, with `view`, `endpoint` and `full`.
- Q4: src/imap.rs `a_scram_session_sends_a_drawn_nonce`, with `scram` (io-imap names no `an_empty_scram_nonce_is_drawn_from_the_random_module`).
- Q5: `FiringShared::triggers` and the dav and pimdir tests reading it.
- Q6: the hook and command tests.
- Q8, Q9, Q11: the 10 O rows (src/jmap.rs 6 on `Mock`, src/dav.rs 3 on `fake`, src/gmail.rs `a_watch_left_a_cursor_reads_what_moved_since` on http_script.rs).
- Q10: src/imap.rs `a_second_arrival_is_reported_after_a_silent_resolver`, with the `SILENCE` test copy.
- Q12, Q13: G1 on Fastmail and the CI shape of the containers.
- F: src/jmap.rs `a_subscription_presents_the_credential_resolved_again`, until G4.
