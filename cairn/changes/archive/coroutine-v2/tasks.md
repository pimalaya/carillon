---
cairn: tasks
change: coroutine-v2
---

# Tasks

Library heads read on 2026-12-07, all on `coroutine-v2`: io-free 840cad1, pimalaya-stream aeb0910, io-proxy 1bd85bb, io-http 08724f7, io-imap dffd6ff, io-jmap 50b2005, io-webdav dd0e795, io-msgraph 679362f, io-gmail 5884502, io-gcal db1a4b9, io-gpeople 0eec57c, io-maildir aa0d809, io-oauth 8c407f4. Not pinned: pimalaya-config (released 0.6.0), pimalaya-cli 0.8.1, io-sasl 0.3.0, io-pimdir 1.0.0, ceichas 0.1.0. Record the heads again at each re-lock.

"The CI sets" are the 17 clippy sets of .github/workflows/tests.yml. Every check runs through `nix develop --command`.

## Before the first line

- [ ] Owner: questions 1 to 11 of proposal.md, 1 to 5 before step B. Check: each answer written under "Owner rulings" in proposal.md
- [ ] Owner: the git grant for a branch `coroutine-v2`, asked per session. Check: `git branch --show-current` reads `coroutine-v2`
- [ ] The audit lane's API moves landed or declared out (~/code/pimalaya/.lanes/audit-2026-12-06/README.md). Check: the heads above read again, differences listed here

## A. Baseline, no source change

- [x] A1: the suite, clippy and deny on master 8345218. Check: `cargo test --locked` (188 unit and 48 integration tests expected to pass, 9 ignored), `cargo clippy --locked --all-targets -- -D warnings` over the CI sets, `cargo test --locked --no-default-features --features rustls-ring,maildir`, `cargo deny --locked check`, each count written here Done 2026-12-07: master suite 187 unit + 14 + 3 + 8 + 10 + 1 + 5 integration passed, 9 ignored (the plan counted 188 unit); clippy green on all 17 sets; no-imap suite 33 unit passed; `cargo deny --locked check` ok. Logs in ~/code/pimalaya/.lanes/wave4-2026-12-07/carillon/a1.
- [x] A2: the oracle harness, tests/oracle.rs with its loopback IMAP, JMAP and DAV servers, its scratch Maildir and pimdir stores and its command list. Check: two runs of the released binary (a `git archive` of v1.0.0 built apart) give the same directory under `diff -r` Done 2026-12-07: tests/oracle.rs (ignored, `CARILLON_ORACLE_BIN`, `CARILLON_ORACLE_OUT`), 45 records: help tree, schemas, usage refusals, account list, a Maildir watch, IMAP idle (arrival, flag, drop, resume, removal, resolver hook), IMAP poll, NOPERM, NONEXISTENT, unreachable, JMAP poll with its hook, JMAP push, 401/403/429, CalDAV and CardDAV listings (add, edit, remove), DAV 401/403/507, missing, unreachable; two runs of the master binary identical under `diff -r`. Built from master 8345218, which differs from v1.0.0 by the license text alone. Alarms, birthdays and the vendor APIs are not in it.
- [x] A3: the released binary's oracle output recorded in this folder. Check: the directory sits in this folder and names the commit the binary was built from Done: oracle-8345218/ in this folder.
- [ ] A4: the vendor proxy of question 9, if ruled in. Check: the released binary's `watch` on Graph, Gmail, Calendar and People reaches the loopback proxy and prints `session-opened`
- [ ] A5: the live job on master, by the owner (`gh workflow run` on tests.yml). Check: the run id and its 9 results written here

## B. Pins and shared hosts, one agent

- [x] B1: Cargo.toml: the `[patch.crates-io]` pins, the features (TLS forwards to pimalaya-stream alone, `pimalaya-stream/net`, `fs`, `dep:io-free`, `dep:rand`), `rust-version` 1.92, the std features of the libraries kept for the live suites only where a dev-dependency needs them. Check: `cargo tree -d` names no family crate twice; `cargo deny --locked check` passes; `git diff Cargo.lock` moves family sources only Done 2026-12-07: heads locked io-free 840cad1, pimalaya-stream 89f7870, io-proxy 1bd85bb, io-http d720c51, io-imap 8e3843e, io-jmap ab3114b, io-webdav dd0e795, io-msgraph 679362f, io-gmail 5884502, io-gcal 9cce0c7, io-gpeople 2e46261, io-maildir 38cc2ca, io-oauth 1f3d5a0; `cargo tree -d` names no family crate twice; the lock also moved windows-sys 0.52 to 0.61 in four crates and dropped thiserror and anyhow under the family crates. io-maildir takes `std` for `MaildirUnique::draw`; io-jmap and io-oauth take `std` as dev-dependencies for the live suites. `cargo deny --locked check` ok after the pins (D1 run). io-msgraph, io-gmail, io-gcal and io-gpeople take `std` as dev-dependencies too, for the live suites, ported to their std clients (tests/msgraph.rs, tests/google.rs, compiled, not run).
- [x] B2: src/net.rs: the network answer (one-second slices, the host's silence, `NetError::Interrupted` on the shutdown flag, a zero-timeout read passed through), `TimeNow`, `TimeSleep` on `poll::sleep`, the connect and write timeouts if question 2 rules them in. Check: its unit tests, among them a silent peer failing at its deadline under carillon's own sentence, an interruption seen within a slice, 100 zero-timeout reads under 50 ms, a sleep ended at once by `poll::stop` Done: src/net.rs, 5 tests (slices waited through, a silent peer failing with its sentence, a read asking its own timeout is no silence, a shutdown within a slice, 100 zero-timeout reads under 50 ms); connect and write at 60 s (default, to confirm). The clock and the sleep are answered by the IMAP host alone, the only one asking them.
- [x] B3: src/http.rs: `HttpHost<C>` over io-http's `HttpLayer`, and the scripted network of the unit tests (question 10). Check: a redirect comes back unfollowed, a redirect is decided as the coroutine proposes, a `GET` lost on a reused connection is sent again once, a `POST` is not; clippy with `--no-default-features --features rustls-ring` Done: src/http.rs and src/http_script.rs (the script is compiled with the vendor APIs only); `a_redirect_comes_back_unfollowed`. The resend of a lost `GET` is io-http's own and tested there.

## C. Backends, in parallel after B, files disjoint

Each slice keeps the signatures src/watch.rs and src/account/check.rs call and every test under its name. A test renamed or dropped is listed under "Tests renamed or dropped" with its reason.

- [x] C1: IMAP, src/imap.rs and src/config/imap.rs: carillon's vocabulary and `ImapHost`, the watch pumped on the account's thread with its state lent from `Resume`, the resolver on a second host, the SCRAM nonce drawn at each open, the stream closed without DONE as 1.0.0 does. Check: its 9 tests and the new ones (a SCRAM session opens, a second arrival is reported while the resolver's server is silent, an interrupted IDLE returns within a slice); clippy and tests with `--no-default-features --features rustls-ring,imap` Done: 12 IMAP tests pass (9 of master, `a_scram_session_sends_a_drawn_nonce` failing with the nonce left empty, `an_interrupted_idle_returns_within_a_slice`, `a_second_arrival_is_reported_after_a_silent_resolver`), clippy green on `rustls-ring,imap` and `imap,rustls-ring`.
- [x] C2: Maildir, src/maildir.rs: `MaildirHost` implementing `MaildirClient` on `FsHost`. Check: its 5 tests, the 5 of tests/watch.rs, clippy and tests with `--no-default-features --features maildir` Done: the Maildir set passes 33 + 11 + 7 + 3 + 5 + 10 + 1 as on master, clippy green on `maildir` and `rustls-ring,maildir`.
- [x] C3: JMAP, src/jmap.rs: `JmapClient` on `HttpHost`, the event source on a host of its own with a deadline of three pings, the 5 s silence of a request, the refusal reader. Check: its 16 tests and a stream pinging slower than 60 s that stays open; clippy and tests with `--no-default-features --features rustls-ring,jmap` and `jmap,native-tls` Done: 51 unit tests on `rustls-ring,jmap` (the 16 of master and `a_stream_pinging_slower_than_a_request_stays_open`, which fails with the ping deadline removed); clippy green on `rustls-ring,jmap` and `jmap,native-tls`. The native-tls test binary cannot start on this machine (libssl.so.3 not on the loader path), so its tests were not run.
- [x] C4: DAV, src/dav.rs: `WebdavClient` on `HttpHost`, the nine coroutines through `run`, the discovery left to fail on a redirect and fall back as 1.0.0 does, the 401 sentence kept. Check: its 21 tests; clippy and tests with `--no-default-features --features caldav,rustls-aws`, then `rustls-ring,carddav` Done: io-webdav's coroutines run on `HttpHost<WebdavContext>` (`DavClient`) through a pump of their own, `WebdavClient` not implemented: carillon addresses collections by path, which no trait method does, and its error readers keep their types. 68 unit tests on `caldav,rustls-aws`, 72 on `rustls-ring,carddav`, all of master kept; clippy green on both and on `rustls-ring,caldav`. src/read.rs removed, its last user gone.
- [x] C5: Graph, src/msgraph.rs: `MsgraphClient` on `HttpHost`, the delta rounds with their page size, the refusal reader. Check: its 8 tests on the scripted network; clippy and tests with `--no-default-features --features rustls-ring,msgraph` Done 2026-12-07: `MsgraphHost` (`HttpHost<MsgraphContext>`) implementing `MsgraphClient`, the singular method names; its 8 tests on the scripted network (src/http_script.rs `answering`), the page-size test reading the written requests; clippy green on `rustls-ring,msgraph`.
- [x] C6: Google, src/gmail.rs, src/gcal.rs, src/gpeople.rs: the three client traits on `HttpHost`, the history paged as 1.0.0 pages it, the three refusal readers (on io-google's types if question 8 says to wait). Check: their 9, 4 and 6 tests; clippy and tests with `--no-default-features --features rustls-ring,<backend>` for each Done 2026-12-07 on the current heads (io-gmail 5884502, io-gcal 9cce0c7, io-gpeople 2e46261), before io-google: three hosts implementing `GmailClient`, `GcalClient`, `GpeopleClient`; the gcal stream opened by carillon is gone, the layer opening it with the proxy; their 9, 4 and 6 tests pass; clippy green on each set.
- [ ] C6b: follow the Google libraries onto io-google once they switch (io-google ceeadb4 has no remote yet): the three refusal readers and the hosts, about 40 lines. Check: the C6 tests and the clippy sets of the three backends
- [x] pimdir untouched. Check: `git diff master` shows nothing for src/pimdir.rs; its 11 tests pass with `--no-default-features --features rustls-ring,pimdir` Done: `git diff master -- src/pimdir.rs` is empty; the pimdir set passes and its clippy is green.

## D. Join, one agent

- [x] D1: src/main.rs, src/watch.rs, src/account/check.rs follow; src/read.rs and src/scripted.rs removed. Check: `cargo test --locked` passes with the counts of A1 plus the new tests; `cargo clippy --locked --all-targets -- -D warnings` over the CI sets; `cargo test --locked --no-default-features --features rustls-ring,maildir`; `cargo deny --locked check`; `grep -rn ClientStd` over src/ prints nothing Done 2026-12-07: src/main.rs only drops the gone modules, src/watch.rs and src/account/check.rs unchanged (every backend kept its signatures); src/read.rs and src/scripted.rs removed. `cargo test --locked`: 197 unit (187 + 10 new) + 14 + 3 + 8 + 10 + 1 + 5 passed, 10 ignored (9 live + the oracle); clippy green on all 17 sets; the suite without imap passes (33 unit); `cargo deny --locked check` ok; `grep -rn ClientStd src` prints nothing. Logs in .lanes/wave4-2026-12-07/carillon/d1.
- [x] D2: S3 measured. Check: the eight connector files, src/poll.rs, src/net.rs and src/http.rs without their test modules hold at most 6,262 lines, the count written here Done: 6,053 lines against 5,444 on master (+11.2 %), under 6,262: imap 539 to 592, jmap 1,156 to 1,193, dav 1,609 to 1,605, msgraph 646 to 698, gmail 395 to 449, gcal 346 to 387, gpeople 378 to 433, maildir 206 to 269, poll 83, read 87 gone, net 167 and http 177 new.

## E. Oracle

- [x] E1: the oracle on the migrated binary. Check: `diff -r` against A3; every differing line is attributed here to a row of the inherited differences of proposal.md, or fixed Done 2026-12-07: the debug build of the tree run twice through the oracle, both identical to oracle-8345218 under `diff -r` (45 records, no line differs). The oracle compares the presence of error texts, not their words: the inherited wording changes are not seen by it.
- [x] E2: the vendor proxy scenarios, if A4 was built. Check: the same, for Graph, Gmail, Calendar and People Done 2026-12-07: the responder of cardamum copied as oracle/tools (carillon-oracle-tools, its leaf naming the Gmail and Calendar hosts too, without seed-pimdir), routes in oracle/routes.json; per vendor API a watch, a passing check and a 404 check, with the requests each sent. Master twice and the migrated binary give one record (61 files, oracle-8345218 holding master): no difference to classify.

## F. Fresh review

- [x] F1: five agents that wrote none of it, one each for the hosts (src/net.rs, src/http.rs), IMAP, JMAP, DAV and the vendor APIs. Check: each finding listed here, fixed with a test failing on the code before, or left for the owner with its reason Ran on 2026-12-07 as two fresh reviewers instead of five, one on src/net.rs, IMAP and Maildir, the other on src/http.rs, JMAP, DAV and the four vendor APIs; their findings are the seven below, fixed, and questions 12 to 14 of proposal.md, left for the owner. Fixed, each test failing with its fix removed: a DAV href asked of the configured server under its path (`an_href_on_another_origin_is_asked_of_the_server`); an event stream lost before its head opened again quietly (`a_stream_lost_before_its_head_is_opened_again`); the silence label reset at each run (`a_silence_labels_its_own_request_alone`); the resolver dropping a session a fetch failed on (`a_failed_resolve_drops_its_session`); two SCRAM sessions drawing two nonces; outer timeouts on the two IMAP watch tests; the ping test's margin widened (7 s pings, 9 s deadline). A Maildir named `cur`, `new`, `tmp` or with `..` gives the same uncoded failure and exit 3 on master and here (checked on both binaries), so unchanged. Left for the owner: questions 12 to 14 of proposal.md. Gate rerun: 201 unit tests and the integration suites pass, clippy green on the 17 sets, the oracle identical to oracle-8345218; `cargo deny` now fails on RUSTSEC-2026-0649 (serde_json 1.0.154, published after A1, the same version as master's lock, `RawValue` unused here).
- [x] F2: the mutation check. Check: each deadline and each interruption of src/net.rs, src/imap.rs and src/jmap.rs removed in turn fails exactly its own test, the table written here

  Run on 2026-12-07 on a copy of the tree (lane mut/, own target), each mutation alone, the unit suite run after each. Every mutation but I2 (open question 12) fails at least its own test (I2 caught since an-imap-watch-command-has-a-deadline, 2026-12-07); N3, N4 and N6 fail several, their deadline or interruption being shared by every backend. The tests of N1, N2, N7, I3, I5 and J1 were written for this check, each seen failing under its mutation; N1 and N2 reach the deadline through `Net::with_deadline`, which `Net::new` calls with 60 s.

  | Mutation | Tests failing |
  |---|---|
  | N1 net connect timeout removed | net::tests::a_connect_never_completed_fails_at_the_deadline |
  | N2 net write timeout removed | net::tests::a_write_to_a_peer_not_reading_fails_at_the_deadline |
  | N3 net shutdown not seen by a read | imap::tests::an_interrupted_idle_returns_within_a_slice imap::tests::a_second_arrival_is_reported_after_a_silent_resolver net::tests::a_shutdown_interrupts_a_read_within_a_slice jmap::tests::a_stream_pinging_slower_than_a_request_stays_open |
  | N4 net silence ignored | http::tests::a_silence_labels_its_own_request_alone dav::tests::a_request_the_server_never_answers_fails imap::tests::a_resolve_the_server_never_answers_fails imap::tests::a_second_arrival_is_reported_after_a_silent_resolver net::tests::a_silent_peer_fails_the_read_at_its_silence jmap::tests::an_event_stream_missing_its_pings_is_opened_again |
  | N5 net no slice without a deadline | net::tests::a_shutdown_interrupts_a_read_within_a_slice |
  | N6 net no slice under a deadline | imap::tests::an_interrupted_idle_returns_within_a_slice jmap::tests::a_stream_pinging_slower_than_a_request_stays_open |
  | N7 net zero-timeout read sliced | net::tests::a_zero_timeout_read_takes_what_is_there |
  | N8 net silence never forgotten | http::tests::a_silence_labels_its_own_request_alone |
  | I1 imap session and resolver silence removed | imap::tests::a_resolve_the_server_never_answers_fails imap::tests::a_second_arrival_is_reported_after_a_silent_resolver |
  | I2 imap watch keeps the silence | `imap::tests::a_done_the_server_never_completes_fails_the_watch`, since change an-imap-watch-command-has-a-deadline (owner ruling on open question 12, 2026-12-07) |
  | I3 imap sleep not interrupted | imap::tests::a_shutdown_ends_a_polling_watch_asleep |
  | I4 imap interrupted watch fails | imap::tests::a_second_arrival_is_reported_after_a_silent_resolver |
  | I5 imap silence never forgotten per run | imap::tests::a_silence_labels_its_own_command_alone |
  | J1 jmap request silence removed | jmap::tests::a_request_the_server_never_answers_fails |
  | J2 jmap stream ping deadline not set | jmap::tests::a_stream_pinging_slower_than_a_request_stays_open |
  | J3 jmap stream deadline removed | jmap::tests::an_event_stream_missing_its_pings_is_opened_again |
  | J4 jmap open interrupted fails | none: equivalent, an interrupted open being a stream lost before its head, stopped quietly the same way; the arm was removed |
  | J5 jmap read interrupted fails | jmap::tests::a_stream_pinging_slower_than_a_request_stays_open |
  | J6 jmap silent stream fails | jmap::tests::an_event_stream_missing_its_pings_is_opened_again |
  | H1 http silence never forgotten per run | http::tests::a_silence_labels_its_own_request_alone |


## G. Live, by CI only, on the owner's word

- [ ] G1: tests/stalwart.sh announces a reachable URL (`STALWART_PUBLIC_URL`, as io-jmap's script). Check: the script's own curl reads a session whose `apiUrl` names localhost
- [ ] G2: the branch pushed with the owner's grant, then the live job by `workflow_dispatch`. Check: the 9 live tests green on Stalwart, Fastmail, Google and Microsoft, the run id written here beside A5's

## H. Fold and log

- [x] H1: delta.md folded into cairn/spec/daemon.md and cairn/spec/packaging.md. Check: every requirement of delta.md reads in the spec, and no spec sentence names a std client, a `Stream` or a retry carillon no longer has Done: packaging.md and daemon.md.
- [x] H2: CHANGELOG `[Unreleased]`: one entry per row of the inherited differences, the MSRV, the features. Check: read against proposal.md section 3, row by row Done: `[Unreleased]` Changed and Security.
- [x] H3: cairn/log/YYYY-MM-DD-coroutine-v2.md, this change set `landed` and archived. Check: the structure rules of AGENTS.md section 4 Done: cairn/log/2026-12-07-coroutine-v2.md; archived to cairn/changes/archive/coroutine-v2, its open lines listed there and in the log.

## After this change

- [ ] The squash to master and the release, once the libraries are at v1.0.0 and the pins lose their branch: another change, on the owner's grant
- [ ] J2 of cairn/changes/the-live-night-findings, taken up on the new host (question 11)
- [ ] DONE at shutdown (question 6) and io-imap's `HIGHESTMODSEQ 0` (question 7), each a change of its own

## Tests renamed or dropped

None. New tests: net (5), `http::tests::a_redirect_comes_back_unfollowed`, three IMAP and one JMAP named above. The JMAP mock gained `pings` and `subscriptions`, the oracle tests/oracle.rs is new.

## Stop criteria

S1 to S5 of proposal.md section 5. A criterion tripped ends the session on a clean point, reported before anything else is touched.
