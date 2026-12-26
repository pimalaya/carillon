---
cairn: delta
change: on-endpoints
---

# Delta

## MODIFIED Requirements

### Requirement: The daemon owns the connection lifecycle
The daemon SHALL own reconnection: a session that ends, for any reason other than a requested shutdown or a backend the build leaves out, SHALL be reopened after a capped exponential backoff, and a session that stayed up long enough to look healthy SHALL reset that backoff. Credentials, a proxy password included, SHALL be resolved per attempt rather than held, so a rotated secret is picked up by the next reconnect and residency stays minimal: a connection opened inside a session (a round retried on a fresh connection, a JMAP event stream) SHALL present the credential resolved for it, never the one the session started with, but for a connection the HTTP layer opens again by itself after the server closed it idle, which carries the session's credential; a server refusing that one fails the round, which is retried on a fresh session with the credential resolved again. The IMAP watch, run by io-pim's `pim_watch` on one app, SHALL resolve both at each opening: its endpoint forgets the credential before it opens, and its net module builds its view, the proxy password with it, again at each connection but the first. A session reopened after its connection was lost SHALL report what moved meanwhile where its backend can tell: IMAP SHALL resume from the UIDs and flags the lost watch knew, and Gmail from the history cursor the lost session had reached, both held in memory for as long as the account is watched. An IMAP session that ended on a refusal rather than a lost connection SHALL take a new baseline, as every session of the other backends does. An IMAP mailbox recreated under the same name (another UIDVALIDITY) SHALL be taken as a new baseline by the watch itself, no change reported for it and no session lost.

#### Scenario: The connection drops
- **GIVEN** a running watch
- **WHEN** the session ends because the connection dropped
- **THEN** the daemon waits its backoff, resolves the credential again, and reopens the watch

#### Scenario: A token rotated while a JMAP session holds it
- **GIVEN** a JMAP watch whose server, once the session is open, refuses its token with 401 and takes the one the token command now prints
- **WHEN** the next round is retried on a fresh connection, or the event stream is reopened
- **THEN** it presents the new token, and the change that came meanwhile fires its hook rather than losing the session

#### Scenario: A proxy password for each connection
- **GIVEN** an IMAP backend whose `proxy.password` is a command
- **WHEN** the envelope resolver opens a connection, then opens a fresh one after the first failed
- **THEN** the command runs once for each connection

#### Scenario: A message arrives during an outage
- **GIVEN** an IMAP watch whose connection was lost
- **WHEN** a message arrives before the session is reopened
- **THEN** the reopened session fires `on-message-add` for it

#### Scenario: A mailbox recreated during an outage
- **GIVEN** an IMAP watch whose connection was lost, and whose mailbox was deleted and created again meanwhile
- **WHEN** the session is reopened and the server names another UIDVALIDITY
- **THEN** the session opens on a new baseline, no hook fires for the messages it holds, and no other `session-lost` is printed

The two requirements below are of spec/packaging.md.

### Requirement: Carillon is an io-free host
carillon SHALL run every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople, io-maildir, io-pim and pimalaya-config on one catalogue declared with io-free's `app!` (src/app.rs), and SHALL name no std client of a family crate under src/. The network SHALL be carillon's net module over io-net-std, built from the backend's `tls` and `proxy` tables as pimalaya-config's `profile_view` projects them; the environment, the files and the programs the std host of their domain (io-env-std, io-fs-std, io-process-std), IMAP's randomness io-random-std, the clock carillon's time module with a network backend and io-time-std's otherwise, and the notifications io-notify-dbus on Linux and the BSDs, io-notify-rust on macOS and Windows. The catalogue SHALL declare an events module taking io-pim's `PimEvent`, handing each to the sink its run set. The IMAP, JMAP, Microsoft Graph and Gmail backends SHALL open their sessions through io-pim endpoints over their library's binding (`ImapPimConfig`, `JmapPimConfig`, `MsgraphPimConfig`, `GmailPimConfig`), the Maildir backend reading its store from `MaildirPimConfig`, and SHALL call their library's extension traits on the session the endpoint keeps; the IMAP watch SHALL be io-pim's `pim_watch` over io-imap's binding. The DAV backends SHALL run io-webdav's coroutines through its session, addressing collections by path, an href a server returns asked of the configured server under its path alone. An `App` SHALL be built per connection from its backend's view and dropped with it, but for the IMAP watch, whose app lives for one run of `pim_watch` and builds its view again at each connection. The pimdir backend SHALL keep io-pimdir 1.x's reader, which is no io-free coroutine. A build SHALL hold one version of each family crate.

#### Scenario: No std client in the sources
- **GIVEN** the sources of carillon
- **WHEN** `grep -rn ClientStd` runs over src/
- **THEN** it prints nothing

#### Scenario: One version of each family crate
- **GIVEN** any feature set the CI `features` job builds
- **WHEN** `cargo tree -d` runs
- **THEN** it names no io- crate and no pimalaya- crate twice

### Requirement: Two test levels
Unit tests SHALL live in the closing `mod tests` of the file whose items they test. A failure policy carillon decides SHALL be a function those tests call with its inputs, never a peer they script: a socket read's next step, its slicing and its silence (`read_step`, `sliced`, `Silence`, `labelled` in src/app/net.rs), the one retry of an envelope fetch (`retried_once`), a polling round run again on a fresh client (`poll::retried`), how a JMAP event stream ends (`stream_end`), where a Gmail history listing resumes (`history_step`), and the code each backend reads from a refusal its library builds. Integration tests SHALL live under tests/ and run the built binary on local files, the OS and the live suites. A test file SHALL hold every helper it uses: no module is shared between test files, each live suite holding its own `live` module.
