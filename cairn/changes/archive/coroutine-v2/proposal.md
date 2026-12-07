---
cairn: change
id: coroutine-v2
status: landed
created: 2026-12-07
---

# Carillon as an io-free host

## Why

The owner ruled on 2026-12-05 that an application is an io-free host and uses no std client of a family crate (io-free cairn/changes/family-migration, wave 4). Carillon 1.0.0 drives eight family crates through their std clients, or through coroutines pumped by hand over a `Stream`, on the model those crates left on `coroutine-v2`. This is the plan of the move, from a read-only survey of 2026-12-07 (no build, no git write). Nothing is migrated. [M] is read or measured in that survey, with its path; [E] is estimated.

One fact shapes the plan: carillon is long-lived. Himalaya, the reference, bounds every read at one minute (`net::NET_TIMEOUT`). Carillon waits for minutes on purpose (an IDLE, an event stream), must end any read or sleep within a second of a signal (a connect, a TLS handshake or a write still waits up to 60 s, see question 13), and reopens its sessions for days.

## 1. Where it stands

Master at 8345218, tag v1.0.0 at d6dcbfb, clean [M]. src/ holds 20,284 lines, 14,027 without the inline test modules [M].

### Family crates

The `[dependencies]` lines name no feature, but each backend feature turns its library's `std` on (Cargo.toml:19-29) [M]: every network library is built with its std client.

| Crate | Locked | Enabled by | How it is driven [M] |
|---|---|---|---|
| io-imap | 0.12.0 | `imap` (`std`, `scram`) | `ImapClientStd::connect`, then `watch_mailbox`: io-imap's own worker thread, events over a channel (src/imap.rs:229). The resolver pumps `ImapMailboxExamine` and `ImapMessageFetchFirst` by hand over `client.stream` (src/imap.rs:425) |
| io-jmap | 0.11.1 | `jmap` (`std`) | `JmapClientStd`, 12 method kinds and `session_get`, its stream's retry switched off (src/jmap.rs:114); `JmapEventSource` pumped by hand (src/jmap.rs:764) |
| io-webdav | 0.14.0 | `caldav`, `carddav` (`std`) | `WebdavClientStd` as a bag (stream, auth, base URL): carillon opens the `Stream` and pumps nine coroutine kinds by hand at ten call sites (src/dav.rs:1275, 1500) |
| io-http | 0.9.0 | `caldav`, `carddav` (`std`) | `HttpClientStd::default_alpn`, `HttpAuthBasic`, `HttpAuthBearer` only |
| io-msgraph | 0.11.1 | `msgraph` (`std`) | `MsgraphClientStd::connect`, 12 methods |
| io-gmail | 0.10.0 | `gmail` (`std`) | `GmailClientStd::connect`, 3 methods, `client.run(GmailHistoryList)`; io-gmail's history poll is not used, only its page cap |
| io-gcal | 0.6.0 | `gcal` (`std`) | `GcalClientStd::new` over a `Stream` carillon opens (io-gcal 0.6's connect takes no proxy), 2 methods |
| io-gpeople | 0.9.1 | `gpeople` (`std`) | `GpeopleClientStd::connect`, 2 methods |
| io-maildir | 0.5.0 | `maildir` (`client`, `parser`) | the 0.5 `MaildirClient` struct over std::fs: `load_maildir`, `list_entries` |
| io-pimdir | 1.0.0 | `pimdir` (`client`) | `PimdirReader`, `PimdirBlobs`: its rusqlite client |
| io-sasl | 0.3.0 | always (`scram`) | builds `Sasl` values in src/config/imap.rs, no I/O |
| io-oauth | 0.8.0 | dev-dependency | `Oauth20ClientStd` mints the live suites' tokens (tests/common/mod.rs). Production refreshes no token: a bearer is a secret resolved at each open |
| pimalaya-stream | 0.4.1 | `std` | `Stream::connect_tcp`, `Stream::connect_tls`, `Retry::Never`, `Tls`, `Proxy` (src/dav.rs, src/gcal.rs, src/jmap.rs, src/config) |
| pimalaya-cli | 0.8.1 | `signal`, `terminal`, `build` | `Shutdown`, printers, errors |
| pimalaya-config | 0.6.0 | `toml`, `secret`, `notify` | `SecretResolver`, durations, templates, `Timeout` |

### Watched sources

| Source | File, prod lines, unit tests | Reaches its source by | Waits by | Sees a shutdown |
|---|---|---|---|---|
| IMAP, idle or poll | src/imap.rs, 539, 9 | io-imap's worker thread; the resolver on a second connection | IDLE read with 1 s socket wakeups (src/imap.rs:73); a poll sleeps in 1 s steps in the worker | in about 1 s |
| JMAP push | src/jmap.rs, 1,156, 16 | the event stream on a session of its own per subscription; rounds on the client's connection | reads with 5 s wakeups, dead after three pings unread (src/jmap.rs:789) | within 5 s |
| JMAP poll | same | the client's connection | `poll::sleep`, 30 s | at once asleep, within 5 s in a request |
| CalDAV, CardDAV | src/dav.rs, 1,609, 21 | one `Stream` | `poll::sleep`, 60 s; a request's reads wake each second and fail after 60 s of silence (src/read.rs:21) | within 1 s |
| Graph, Gmail, Google People | src/msgraph.rs, 646, 8; src/gmail.rs, 395, 9; src/gpeople.rs, 378, 6 | the std client's stream | `poll::sleep`, 60 s; a 30 s socket deadline retried up to 60 s by pimalaya-stream 0.4.1's default `Retry` | at once asleep, up to 60 s in a request |
| Google Calendar | src/gcal.rs, 346, 4 | a `Stream` of its own | same (src/gcal.rs:47) | same |
| Maildir | src/maildir.rs, 206, 5 | std::fs through io-maildir, a listing every 2 s | `poll::sleep` | at once |
| pimdir | src/pimdir.rs, 539, 11 | a rusqlite reader opened again at each poll, 30 s | `poll::sleep` | at once |

The eight connectors on family coroutines hold 5,275 prod lines; with src/read.rs (87) and src/poll.rs (83), 5,445 [M]. No connect, TLS handshake or write is bounded in 1.0.0: pimalaya-stream 0.4.1's `Stream` has neither timeout [M]. Nothing is watched through the filesystem: Maildir and pimdir are polled, and Cargo.lock holds no inotify or notify crate [M].

**Threads** [M]. The command's thread prints (src/watch.rs:169). One thread per account (src/watch.rs:146) runs one backend session at a time, the first block `-b` allows (src/watch.rs:328), and reopens it after a backoff. Beside it: io-imap's worker per IMAP session, one firing thread per account holding an alarm or birthday hook, living across sessions (src/watch.rs:843), one hook reaper for the process (src/hook/command.rs:113). Sleeps wait on one `Condvar` a shutdown rings (src/poll.rs).

**Tests and CI** [M]. 188 unit tests, 89 of them in the nine connector files; 48 offline integration tests on the built binary (tests/account.rs 14, first_run.rs 10, exit.rs 8, backend_not_built.rs 7, watch.rs 5, docs.rs 3, help.rs 1); 9 live tests, ignored (tests/google.rs, msgraph.rs, jmap.rs). Scripted servers live inside the unit tests only: loopback listeners speaking IMAP (src/imap.rs:559), JMAP with a stateful mock (src/jmap.rs:1372) and DAV (src/dav.rs:1839), and a scripted `Read + Write` stream for the four vendor APIs (src/scripted.rs). CI runs the shared tests job, clippy over 17 feature sets (7 fixed, then each of the 10 backends alone with `rustls-ring`), the suite without imap, and a live job, weekly and by `workflow_dispatch`. No oracle asset exists: no fixed command list, no recorded output.

**Active changes.** cairn/changes/pimalaya-config-follow-up has one line open, the installers' checksums: no source file, no collision. cairn/changes/the-live-night-findings has two rulings open: J2 (the JMAP picture kept across sessions) rewrites the session logic this migration must keep identical, so it is parked (question 11); J3 (the hook reaper's pace) is in src/hook/command.rs, which the migration leaves alone.

## 2. What the libraries offer now

Each library below is on `coroutine-v2`, clean, at the head named in tasks.md [M]. The protocol libraries lost their TLS and `vendored` features, write their errors by hand (no `Display` prints the error it wraps), and put each trait pair under `client`, std not needed.

| Crate | Trait pair | Names carillon uses that are gone | What reaches carillon |
|---|---|---|---|
| io-imap | `ImapClient`, `ImapClientAsync` (src/client.rs:789); the watch is not among its methods | `ImapCoroutine`, `ImapCoroutineState`, the `Wants*` yields, `ImapMailboxExamine`, `ImapMessageFetchFirst`, `client.stream`, `client.fragmentizer`, `client.tags`, `watch_mailbox` | `imap_mailbox_watch` borrows its state and asks `TimeNow`, `TimeSleep`, `ImapMailboxWatchEmit`, `ImapMailboxWatchOpen`; `imap_session_open` refuses an empty SCRAM nonce |
| io-jmap | `JmapClient`, `JmapClientAsync` (src/client.rs:734) | `JmapClientStdError`, `JmapCoroutine`, `JmapEventSourceYield`, `client.stream`, the event source's shutdown flag | one connection per origin the session names; `jmap_event_source_open`, `_next` (a `Change`, a `Ping`, or the end), `_close`; an https session naming another scheme is refused |
| io-webdav | `WebdavClient`, `WebdavClientAsync` (src/client.rs:616) | `WebdavAuth`, `WebdavCoroutine`, `WebdavRedirectYield`, the stream-taking `new` | the credential is the whole `Authorization` value, optional; discovery asks `HttpRedirectDecide` proposing `Stop`; a 300, 304 or 305 fails as its status |
| io-http | `HttpClient`, `HttpClientAsync` | none | `HttpLayer`: one connection per origin, an idle one probed and reopened, a safe method lost on reuse sent again once, a `POST` never, a redirect returned as a value |
| io-msgraph | `MsgraphClient`, `MsgraphClientAsync` (src/v1/client.rs:354) | `MsgraphClientStdConnectOptions`, `MsgraphClientStdError`, the plural method names | singular names (`mail_folder_list`, `contact_delta_with_page_size`) |
| io-gmail | `GmailClient`, `GmailClientAsync` (src/v1/client.rs:260) | `GmailClientStdConnectOptions`, `GmailClientStdError`, `GmailHistoryList` | `history_list`, `label_list`; the history poll is one round per call and asks no clock |
| io-gcal | `GcalClient`, `GcalClientAsync` (src/v3/client.rs:266) | `GcalClientStdError`, `GcalEventsListParams` | `event_list`, `calendar_list_entry_list`; the std client takes a proxy now |
| io-gpeople | `GpeopleClient`, `GpeopleClientAsync` (src/v1/client.rs:269) | `GpeopleClientStdConnectOptions`, `GpeopleClientStdError` | `connection_list`, `contact_group_list` |
| io-maildir | `MaildirClient`, `MaildirClientAsync` (src/client.rs:319): `run`, `store`, `unique` | the 0.5 `MaildirClient` struct, `load_maildir`, `list_entries`, `MaildirClientError::NotDir` | `maildir_load`, `entry_list`, `MaildirLoadError::NotDir`; failures as io-free's `FsError` |
| pimalaya-stream | hosts: `NetHost`, `FsHost`, `TimeHost`, `ProcessHost` | `Stream` and `Retry` leave carillon's code | an `https://` proxy refused, an invalid first proxy variable fails the connection, proxy credentials percent-decoded, ALPN offered under native-tls too |

Every method carillon calls has its twin on the branch [M]. Nothing is missing. What carillon must do itself:

- **The IMAP watch on a host of its own** (io-imap src/watch.rs:485). It runs until its host answers the pending read `NetError::Interrupted` or the pending sleep `TimeInterrupted`. Idle, it hands the running IDLE back (`ImapIdling`) for `imap_idle_done` or a close. Each IDLE read asks the time left before its refresh, on the host's `TimeNow`. io-imap's std client slices that read in steps to look at its flag (src/client.rs:1694); carillon's host does the same.
- **The three old traps of io-imap 0.12.** `HIGHESTMODSEQ 0` is still open: a never-written mailbox under QRESYNC fails with `MissingHighestModSeq` (io-imap src/watch.rs:600). The shutdown gap is half closed: a host can now send DONE, the std worker still drops the connection without it. The QRESYNC parse bug is gone (imap-codec 2.0.0-alpha.10 on both sides).
- **The JMAP event stream** reads through io-http's streaming requests with whatever deadline the host gives. io-jmap notes that a ping pace above its std client's 60 s is lost; carillon's deadline is three pings, 90 s by default, so it must be carillon's host's.
- **Polling.** Graph, the Google APIs, DAV, Maildir and pimdir are polled by carillon's own loops, outside any coroutine: no library asks a sleep for them.
- **No filesystem watch.** io-free's filesystem group has 15 requests, none watching a path (io-free src/fs.rs:433). Carillon 1.0.0 uses none and needs none.
- **pimalaya-stream's hosts.** `NetHost::answer` covers connect, TLS upgrade, read, write and close (stream src/net.rs:453): no interruption flag, no wait over several handles. `TimeHost::interruptible` looks at its flag on a step. `ProcessHost::exec` runs a program to its end, its output captured.

Correctly not on `coroutine-v2`: io-sasl (no I/O, ruling 6), io-pimdir (frozen at 1.x), pimalaya-cli, ceichas. io-google, the base crate of the three Google libraries, exists on master (0.1.0, ceeadb4), but none of the three depends on it yet [M].

**pimalaya-cli with pimalaya-config.** A released pimalaya-cli 0.8.1 and pimalaya-config from its `coroutine-v2` branch live in one binary: neither depends on the other nor on any family crate (their Cargo.toml), and Himalaya's lock on `coroutine-v2` holds exactly that pair [M]. Carillon does not need the branch: its one commit (14803a0) adds `CommandConfig::argv` and `SecretResolver::get` and `insert` for io-pim, which carillon does not use. It stays on the released 0.6.0.

## 3. The target

Blocking, on threads, as in 1.0.0: carillon has no async runtime (no tokio in Cargo.lock), and `NetHost` blocks on one socket at a time, so one loop for every account is not on offer. One thread per account stays. io-imap's worker thread goes: the watch is pumped on the account's thread and its events answered inline. A host is built per session, from the backend block's TLS, proxy and freshly resolved credential, and dropped with the session. Reconnection stays where it is, in the backoff of src/watch.rs and in `poll::retried`, each opening a new host.

| Host | File | On | Serves |
|---|---|---|---|
| the network answer | src/net.rs (new) | `NetHost` | every network host: a read answered in one-second slices up to the host's silence, `NetError::Interrupted` once the shutdown flag is set, a zero-timeout read passed through as asked (the layer's reuse probe); `TimeNow` on a monotonic origin; `TimeSleep` by `poll::sleep` |
| `ImapHost` | src/imap.rs | src/net.rs, a `TagGenerator` | one vocabulary of carillon's own (the net group, `ImapTagNext`, `TimeNow`, `TimeSleep`, `ImapMailboxWatchEmit`, `ImapMailboxWatchOpen`) running `imap_session_open` and `imap_mailbox_watch`, and on a second host the resolver's `imap_mailbox_examine` and `imap_message_fetch_first` |
| `HttpHost<C>` | src/http.rs (new) | io-http's `HttpLayer` over src/net.rs | implements `JmapClient`, `WebdavClient`, `MsgraphClient`, `GmailClient`, `GcalClient`, `GpeopleClient` over the context each backend gives, so each backend keeps its calls. A JMAP subscription gets a host of its own, as it has a session of its own in 1.0.0 |
| `MaildirHost` | src/maildir.rs | `FsHost` | implements `MaildirClient` |
| none | src/pimdir.rs | io-pimdir's reader | unchanged |

Where each concern is answered:

- **TLS**: `NetHost::new(tls, proxy)`, profile 0, from `TlsConfig::into_tls` (src/config/tls.rs); the provider features forward to pimalaya-stream alone. The `alpn` rule is kept (unset takes the protocol's default, an empty list offers none): the resolved list goes to the layer or to the session options.
- **Proxy**: `ProxyConfig::resolve` (src/config/proxy.rs), unchanged.
- **Deadlines**: src/net.rs, per host, at the values of 1.0.0: 60 s of silence for a DAV request, an IMAP envelope resolution and a Graph or Google request, 5 s for a JMAP request, three pings for the event stream, none for a command of the IMAP watch. Connect and write: question 2.
- **OAuth token refresh**: none; io-oauth stays a dev-dependency of the live suites.
- **Secrets**: pimalaya-config's `SecretResolver`, before the call. No `ProcessExec` is asked, so no `ProcessHost`.
- **Clock**: the monotonic one in src/net.rs. The wall clock stays carillon's own code (src/firing.rs:391, src/alarm.rs:152, src/watch.rs:866), read at each pass.
- **Randomness, identity**: the SCRAM client nonce is drawn where the credentials are built, at each open (src/config/imap.rs:244 leaves it empty for the std client to fill), with `rand`, a new direct dependency already in the lock. `MaildirUnique::draw` answers `unique`, which a listing never reaches.

**The clock ruling does not strain carillon.** No coroutine it drives takes the wall clock as a parameter: the long waits ask the monotonic clock by request, at each IDLE refresh, and the dates it fires on are computed by its own code at each pass. The two parameters it gives are the SCRAM nonce, drawn again at every reconnection and never kept, and the Maildir unique name, never used.

**ceichas and `TimeHost` stay apart.** io-free's time is a monotonic duration, which does not count a suspend; an alarm waits for a wall-clock instant, across a suspend and a clock change, with a waker rung from another thread (src/firing.rs:377). The firing thread runs no library coroutine, so no request reaches it. `TimeHost` does not answer the sleeps either: its interruptible sleep wakes on a step, where cairn/spec/daemon.md asks a sleeping watch to wake on the shutdown alone, as `poll::sleep` does.

**Hooks stay off `ProcessHost`.** A hook is spawned with no stdin, its stdout on carillon's stderr, its variables in its environment, in a process group, queued per command, timed out with SIGTERM then SIGKILL, and never waited on by the watch (src/hook/command.rs). `ProcessExec` carries an argv and a stdin and runs to its end, captured. No coroutine asks for a hook.

**Interruption and shutdown.** The first signal sets the flag and rings the `Condvar` (pimalaya-cli's `Shutdown`, `poll::stop`). A sleeping coroutine gets `TimeInterrupted` at once, a reading one `NetError::Interrupted` at its next slice; it returns, and the host is dropped with its sockets. The IMAP watch's state is lent by `&mut` from `Resume` (src/watch.rs:725) and stays current however the watch ends; the rule keeping it only after a lost connection (src/imap.rs:254) is kept.

**io-pimdir.** Carillon keeps 1.0.0 and its `client` feature: `PimdirReader` over rusqlite, called from src/pimdir.rs. That feature brings no family crate (fs4, libc, rusqlite, rustix; io-pimdir Cargo.toml) [M], so no version is doubled. Two models coexist in the binary, io-free hosts for eight libraries and a plain blocking reader for the store. The seam is the file: src/pimdir.rs feeds `FiringShared` and shares nothing else with the network backends.

**Deleted**: src/read.rs; the hand pumps of src/imap.rs, src/dav.rs and src/jmap.rs; the `Stream` connects of src/dav.rs and src/gcal.rs; the channel draining of the IMAP watch; src/scripted.rs, replaced by a scripted network; the TLS and `io-http?/vendored` forwards of Cargo.toml.

**Cargo.toml**: `[patch.crates-io]` pins on `coroutine-v2` for io-free, pimalaya-stream, io-proxy, io-http, io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople, io-maildir and io-oauth; io-sasl, io-pimdir, pimalaya-cli, pimalaya-config and ceichas from crates.io; `rust-version` 1.92. deny.toml already allows the pimalaya organisation's git sources. io-http is one crate under six backends, so the pins move in one step.

### Inherited differences

No config key, exit code, error code or `--json` key moves. By the ruling of 2026-12-06 for Himalaya (3.1.0, the proxy refusals as security fixes), none is a BREAKING entry, and carillon's next release would be 1.1.0 (question 1).

| Difference | From | In carillon |
|---|---|---|
| An `https://` proxy URL is refused | pimalaya-stream | a session fails where the proxy was spoken to in clear; the spec names `socks5`, `socks5h` and `http` only (cairn/spec/daemon.md:412) |
| An invalid first proxy variable fails the connection | pimalaya-stream | `session-lost` where a direct connection was made |
| Proxy credentials percent-decoded, refused when they can never authenticate; `http://proxy:80` reaches port 80 | pimalaya-stream | fixes |
| ALPN offered under native-tls too | pimalaya-stream | `alpn` is read by both providers |
| JMAP follows the session's origins, one connection each; an https session naming another scheme is refused | io-http, io-jmap | a server announcing an unreachable host fails where its configured host answered |
| A closed idle connection is reopened by the layer; a safe method lost on reuse is sent again once | io-http | fewer failed first rounds; that connection carries the session's credential, not one resolved again |
| A 300, 304, 305 or 306 with a `Location` fails as its status | io-webdav, the Google crates | the text of a failed discovery |
| Error texts, one level per message | every library | the `error` and `sources` strings of `session-lost` and of an `account check` row; codes unchanged |
| A dangling link is no entry; a parent that is a file reads as nothing | io-maildir | the listing of an odd Maildir |
| Request bodies no longer traced, URLs redacted | the HTTP libraries | trace logs |
| MSRV 1.92 | family | packagers |

## 4. Steps

Each step ends on its check; tasks.md spells them. "The CI sets" are the 17 clippy sets of .github/workflows/tests.yml.

- **A. Baseline, no source change.** The suite, clippy over the CI sets, the suite without imap and `cargo deny check` on master, counts recorded; the oracle harness; its output on the released binary, recorded; the live job on master, run by the owner.
- **B. Pins and shared hosts, one agent.** Cargo.toml, src/net.rs, src/http.rs, the scripted network. The default build is red from here to D. Check: `cargo tree -d` names no family crate twice; the tests of src/net.rs (a silent peer failing at its deadline, an interruption within a slice, 100 zero-timeout reads under 50 ms).
- **C. Backends, in parallel after B, files disjoint.** C1 src/imap.rs and src/config/imap.rs; C2 src/maildir.rs; C3 src/jmap.rs; C4 src/dav.rs; C5 src/msgraph.rs; C6 src/gmail.rs, src/gcal.rs, src/gpeople.rs. Each keeps the signatures src/watch.rs and src/account/check.rs call and its tests under their names. Check per slice: clippy and tests with `--no-default-features --features rustls-ring,<backend>`, a set CI already builds. One target directory per agent, builds one at a time.
- **D. Join, one agent.** src/main.rs, src/watch.rs and src/account/check.rs follow; src/read.rs and src/scripted.rs go. Check: the whole suite, clippy over the CI sets, the suite without imap, `cargo deny check`, `grep -rn ClientStd` over src/ printing nothing.
- **E. Oracle** on the migrated binary: every difference is on the inherited list, or is fixed.
- **F. Fresh review** by agents that wrote none of it, one per area. Each fix comes with a test failing before it. A mutation check: each deadline and each interruption removed fails its own test.
- **G. Live**, by CI only, on the pushed branch with the owner's grant: the 9 live tests.
- **H. Fold and log.**

Not parallel: A, B, D, E, G, H. The squash to master and the release wait for the libraries' v1.0.0 and are another change.

### The oracle

The output is events over time, so the oracle fixes the order, not the clock. A test program, tests/oracle.rs, runs the binary an environment variable names (the released one, built from a `git archive` of v1.0.0, then the migrated one) through one command list, and writes each command's stdout lines, exit code and hook file to a directory. Two directories are compared with `diff -r`.

- **Servers**: loopback listeners lifted from the unit tests (IMAP over `imap://`, JMAP and DAV over `http://`), scripted by request count, never by time: the Nth `IDLE`, `/changes` or `sync-collection` carries the change. Intervals are one second. A Maildir and a pimdir store are scratch directories the harness changes once it has read `session-opened`.
- **Commands**: `account list`; `account check` per backend, passing, refused (401, `NO`, 403, 429, 507), missing collection, unreachable port, backend left out; `watch -a` per backend and method over an arrival, a flag, an edit, a removal, a lost connection and its reopening, then SIGINT; one CalDAV alarm and one CardDAV birthday a few seconds ahead; `json-schema`; the help tree; the usage refusals.
- **Normalised**: ports, instants, and the `error` and `sources` texts, of which the presence and the `code` are compared.
- **The four vendor APIs** have fixed https hosts. A loopback CONNECT proxy ending TLS with a certificate the account pins through `tls.cert` would bring them in [E] (question 9); without it they rest on their 27 unit tests and the live job.

## 5. Stop criteria

- **S1.** A test of master dropped or renamed without its reason in tasks.md, out of 188 unit, 48 offline integration and 9 live.
- **S2.** The oracle differs from v1.0.0 outside the inherited list: an event sequence, an exit code, an error `code`, a `--json` key, a config key.
- **S3.** The eight connector files, src/poll.rs and the new hosts above 6,262 lines without tests, +15 % of the 5,445 of 1.0.0.
- **S4.** A behaviour change missing from delta.md; a fix without a test failing before it.
- **S5.** Carillon has no allocation suite. In its place: a shutdown slower than in 1.0.0 on any waiting path, or a mutation of step F no test catches.

## 6. Order and prerequisites

Before the first line: the owner's answers to questions 1 to 5; a branch `coroutine-v2` and the git grant per session; and the audit lane's API moves landed or declared out (~/code/pimalaya/.lanes/audit-2026-12-06/README.md: one error type per protocol, the Google libraries onto io-google), since carillon's seven `refusal_code` readers downcast those error types.

The family plan puts carillon after Himalaya, cardamum, calendula, unfog and neverest. That suits its HTTP half: carillon only reads (`GET`, `PROPFIND`, `REPORT`, and `POST` for JMAP), and the twins and neverest will have settled the HTTP host over DAV, Graph and Google. It does not suit its watch half. Carillon is the only application using the IMAP watch or the JMAP event source (a grep over the nine application checkouts) [M], so `imap_mailbox_watch` on a foreign host, `ImapIdling` after an interruption and `jmap_event_source_next` under a host's deadline would be tagged v1.0.0 untried by any application (question 5).

Decided once with the siblings: the HTTP host's shape and its redirect policy (as the coroutine proposes, as Himalaya), the reader of a Google refusal once io-google is in, the release rule for the inherited proxy refusals. Carillon's alone: interruption, the silences, the watch vocabulary, an oracle over time.

## 7. Risks

| Risk | Where | Detected by |
|---|---|---|
| An empty SCRAM nonce reaches `imap_session_open` and is refused | src/config/imap.rs:244 | a unit test opening a SCRAM session on the loopback server; the oracle's SCRAM login |
| The event stream gets a 60 s deadline instead of three pings, or any deadline when `ping` is 0 | `subscribe` in src/jmap.rs, src/net.rs | `jmap::tests::an_event_stream_missing_its_pings_is_opened_again`, and a stream pinging slower than 60 s that must stay open |
| The slices turn the layer's zero-timeout probe into a one-second wait per request | src/net.rs | the 100 probes under 50 ms of step B |
| Carillon's "Server sent nothing for 60 seconds" is lost under io-free's `TimedOut` | src/net.rs: the host that timed the read out must say so | `imap::tests::a_resolve_the_server_never_answers_fails`, `dav::tests::a_request_the_server_never_answers_fails`, unchanged |
| A refusal reader misses a nesting and a coded failure prints `null` | the seven `refusal_code` | the refusal tests kept by name (NOPERM, 403, 429, 507, the DAV preconditions); the oracle's refused checks |
| A rotated token is never picked up because the layer reopens connections itself | src/http.rs with `poll::retried` | `jmap::tests::a_round_retried_presents_the_credential_resolved_again`, `a_subscription_presents_the_credential_resolved_again` |
| The IDLE connection goes unread while an envelope is resolved inline, up to 60 s, where a worker kept reading | src/imap.rs, the `Emit` answer | a test with a silent resolver server and a second arrival: both reported, in order |
| The local Stalwart announces its container's host, unreachable once the layer follows the session's origins | tests/stalwart.sh lacks the `STALWART_PUBLIC_URL` io-jmap's script sets | the CI live job |
| A never-written mailbox under QRESYNC ends every session | io-imap src/watch.rs:600, as in 1.0.0 | the oracle keeps a message in its mailbox; a live run on a fresh account |
| A library head moves under the pins | Cargo.lock | `cargo clippy --locked` over the CI sets at each re-lock |

## 8. Cost

About 0.4 unit [E], two nights. 5,275 connector lines and the 2,941 lines of their unit tests are in play, 0.29 of io-imap's 28,607. Glue costs about half a protocol port per line, the pictures, reconciliations and summaries not moving. Then the oracle harness, new and specific to a program that prints over time (0.1), the interruption and deadline tests with their mutation check (0.05), the fresh review and the live run (0.1). Night 1: A, B, C1, C2, C3. Night 2: C4, C5, C6, D, E, F, then G and H on the owner's word. The hosts add about 300 lines and the deletions take about 250 [E], far under S3.

## 9. Open questions for the owner

1. **The version.** Do the inherited proxy refusals ship in a 1.1.0 as security fixes, as ruled for Himalaya 3.1.0? Recommended: yes. Otherwise a 2.0.0 and a migration guide for two proxy cases.
2. **Connect and write deadlines.** 1.0.0 has none: a black-holed connect holds a session, and a Ctrl+C, until TCP gives up. `NetHost` now offers both. Recommended: 60 s each, a requirement of its own in delta.md, with tests failing before. Otherwise parity, and the hole stays.
3. **One read answer for every backend.** Slicing every read at a second makes a JMAP, Graph or Google request in flight see a shutdown within a second, where it takes 5 s and up to 60 s in 1.0.0. Recommended: accept it, written in delta.md. Otherwise each backend keeps its pace: about 30 more lines [E] and the slow Ctrl+C.
4. **IMAP without the trait pair.** `ImapClient` does not carry the watch, and its methods run over io-imap's `Imap` vocabulary. Recommended: one vocabulary of carillon's own for the session, the watch and the resolver, and no `ImapClient` implementation. Otherwise the trait for the resolver and a second pump for the watch: the session and command code compiled twice.
5. **When.** Recommended: slices C1 and C3 (after A and B) before io-imap and io-jmap are tagged v1.0.0, the rest in the family plan's order. Otherwise a defect of the watch or the event source found after the tag costs a 1.0.1, or a 2.0 if it sits in a signature.
6. **DONE at shutdown.** The coroutine now hands the IDLE back, so carillon could end it with DONE (io-imap#8). Recommended: not here, this change closing the stream as 1.0.0 does; a change of its own after, with a bounded wind-down. Doing it here puts a wire change inside the migration.
7. **`HIGHESTMODSEQ 0`.** Recommended: an io-imap change before its v1.0.0, reading it as no baseline yet; carillon changes nothing. Otherwise a fresh mailbox keeps failing its watch until a first message is written.
8. **io-google.** Recommended: C6 waits for the three Google libraries' switch to io-google if it lands first; else port now and follow, about 40 lines in three readers [E].
9. **The oracle for the vendor APIs.** Recommended: build the pinned-certificate CONNECT proxy, about 150 lines of test code [E]: 1,765 of the 5,275 connector lines have no other offline end-to-end check, and it exercises the proxy path. Otherwise half a night saved, and S2 rests on the live job for Graph, Gmail, Calendar and People.
10. **Test scripts.** The scripted network as a `#[cfg(test)]` module of carillon, as Himalaya's src/http_script.rs, or from the planned pimalaya-tests crate? Recommended: the crate if it exists when B starts, else a module of about 110 lines [E], moved later.
11. **J2 of the-live-night-findings.** Recommended: parked until this change landed, then taken up on the new host. Ruling it first means writing it twice.
12. **The IMAP watch's commands have no read deadline** (raised by the fresh review of 2026-12-07). src/imap.rs drops the host's silence once the session is open (`set_silence(None)`), as 1.0.0 did and as section 3 says ("none for a command of the IMAP watch"), so a server that stops answering DONE, EXAMINE or UID FETCH holds the watch until TCP gives up or a signal comes. The reviewer's reasoning: keeping `Some(SILENCE)` for those commands bounds them at 60 s, the IDLE read itself already asking its own refresh timeout, so nothing the watch waits for on purpose would be cut. Recommended: keep 1.0.0's behaviour here and change it apart, with a test, since it changes when a session is reported lost.
13. **A shutdown cuts reads and sleeps, not a connect, a handshake or a write** (fresh review, 2026-12-07). The sliced reads see a signal within a second; a connect, a TLS handshake or a write runs to its 60 s deadline (pimalaya-stream offers no interruption there). delta.md already says so (*A wait is ended by its host* names sleeps and reads); the Why of this proposal said "any wait" and is aligned now. Recommended: accept, as 1.0.0 had no bound at all there; otherwise an interruption hook in pimalaya-stream, a library change.
14. **A Maildir that disappears reports every message removed, then re-added** (fresh review, 2026-12-07; as in 1.0.0). io-maildir turns a missing directory into an empty listing, so a mailbox unmounted for a poll reads as emptied, then filled again. Pre-existing, so not changed here. Recommended: a change of its own, reading a missing `cur` or `new` as a failed poll, kept quiet as the other listing failures are.

## Defaults taken, to confirm

Taken on 2026-12-07 for the port to go on, none ruled by the owner yet; each is a default to confirm, the fold rewriting delta.md if one is ruled otherwise.

- Question 1: the next version is 1.1.0, the inherited proxy refusals as security fixes.
- Question 2: connect and write wait 60 s each (src/net.rs `NET_TIMEOUT`), a requirement of delta.md.
- Question 3: every network read is sliced at one second, a JMAP, DAV, Graph or Google request included.
- Question 4: IMAP runs over carillon's own vocabulary (`CarillonImap`), no `ImapClient` implementation.
- Question 5: C1 and C3 first, done before the other backends.
- Question 6: no DONE at shutdown, the stream closed as in 1.0.0.
- Question 8: the Google connectors are ported last, with a follow-up slice for io-google.
- Question 9: no vendor proxy written here; carillon copies cardamum's if it lands.
- Question 10: the scripted network is a `#[cfg(test)]` module (src/http_script.rs, Himalaya's).
- Question 11: J2 parked.
- pimalaya-config stays on crates.io 0.6.0.
- DAV drives io-webdav's coroutines on its host instead of implementing `WebdavClient` (tasks.md, C4).

## Library gaps met during the port

- io-imap: `HIGHESTMODSEQ 0` still fails a never-written mailbox under QRESYNC (src/watch.rs:600); the SCRAM nonce is the caller's to draw, an empty one refused.
- io-webdav (dd0e795, src/rfc4918.rs:1286-1305): `resolve` joins a path to the base URL, so an absolute href a server returns (another origin, or `http://` behind a proxy ending TLS) becomes the request URL, the credential sent there. carillon asks an href's path alone of the configured server (src/dav.rs `href_path`).
- The client error types of io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal and io-gpeople leave what they wrap out of the error's source chain; carillon's refusal readers match the client error types themselves.
- io-webdav's `WebdavClient` addresses collections by id under a discovered home set; carillon addresses them by path, so it runs io-webdav's coroutines on its host instead.
