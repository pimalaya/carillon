---
cairn: delta
change: jmap-watch-on-pim-watch
---

# Delta

## ADDED Requirements

## MODIFIED Requirements

### Requirement: The daemon owns the connection lifecycle
The daemon SHALL own reconnection: a session that ends, for any reason other than a requested shutdown or a backend the build leaves out, SHALL be reopened after a capped exponential backoff, and a session that stayed up long enough to look healthy SHALL reset that backoff. Credentials, a proxy password included, SHALL be resolved per attempt rather than held, so a rotated secret is picked up by the next reconnect and residency stays minimal: a connection opened inside a session (a round retried on a fresh connection) SHALL present the credential resolved for it, never the one the session started with, but for a connection the HTTP layer opens again by itself after the server closed it idle, which carries the session's credential; a server refusing that one fails the round, which is retried on a fresh session with the credential resolved again. The IMAP and JMAP watches, each run by io-pim's `pim_watch` on one app, SHALL resolve both at each opening: the endpoint forgets the credential before it opens, and the net module builds its view, the proxy password with it, again at each connection but the first; a JMAP event stream rides its session's credential, and a JMAP round failing on a session that already read its collections, or an event stream the server refuses with 401 or loses its connection to when it is opened again, SHALL have the session opened again at once, both resolved again, no `session-lost` nor `session-opened` printed; only when that fresh session fails too is the session lost. A session reopened after its connection was lost SHALL report what moved meanwhile where its backend can tell: IMAP SHALL resume from the UIDs and flags the lost watch knew, JMAP from the state and the ids it knew, and Gmail from the history cursor the lost session had reached, all held in memory for as long as the account is watched. An IMAP session that ended on a refusal rather than a lost connection SHALL take a new baseline, as every session of the other backends does; a JMAP one SHALL keep what it knew whatever ended it. An IMAP mailbox recreated under the same name (another UIDVALIDITY), or a JMAP collection found under another id when a session opens, SHALL be taken as a new baseline by the watch itself, no change reported for it and no session lost.

#### Scenario: The connection drops
- **GIVEN** a running watch
- **WHEN** the session ends because the connection dropped
- **THEN** the daemon waits its backoff, resolves the credential again, and reopens the watch

#### Scenario: A token rotated while a JMAP session holds it
- **GIVEN** a JMAP watch whose server, once the session is open, refuses its token with 401 and takes the one the token command now prints
- **WHEN** the next round or the event stream is refused
- **THEN** the session is opened again at once with the new token, neither `session-lost` nor `session-opened` printed, and the change that came meanwhile fires its hook from what the watch knew

#### Scenario: A proxy password for each connection
- **GIVEN** an IMAP backend whose `proxy.password` is a command
- **WHEN** the envelope resolver opens a connection, then opens a fresh one after the first failed
- **THEN** the command runs once for each connection

#### Scenario: A message arrives during an outage
- **GIVEN** an IMAP or JMAP watch whose connection was lost
- **WHEN** a message arrives before the session is reopened
- **THEN** the reopened session fires `on-message-add` for it

#### Scenario: A mailbox recreated during an outage
- **GIVEN** an IMAP watch whose connection was lost, and whose mailbox was deleted and created again meanwhile
- **WHEN** the session is reopened and the server names another UIDVALIDITY
- **THEN** the session opens on a new baseline, no hook fires for the messages it holds, and no other `session-lost` is printed

### Requirement: Arrivals are resolved only when a hook wants them
A watch learns that an item arrived, and sometimes what it says. A backend SHALL report an arrival together with the summary it already read, and SHALL read one it does not have only when the active backend configures the arrival hook of that domain. IMAP and JMAP SHALL read one on a second session, never the one holding the watch, a change naming a UID or an email id and nothing more, JMAP through an `Email/get` of the envelope properties alone. A subject and a display name SHALL reach a hook as text, RFC 2047 encoded words decoded (adjacent ones joined, RFC 2047 §6.2), on IMAP and Gmail alike, a header holding no encoded word reading as written; an address is never decoded. The sender and the recipient SHALL be the first mailbox of the `From` and `To` lists on every backend, Gmail reading its headers as RFC 5322 §3.4 reads an address list, so a quoted display name holding a comma stays one name. A backend that can read no envelope SHALL leave the summary empty, and a resolution failure SHALL degrade to an unresolved event rather than ending the watch.

#### Scenario: An account with no arrival hook
- **GIVEN** an account whose only hook is `imap.hooks.on-flag-add`
- **WHEN** a message arrives
- **THEN** no envelope is fetched and no second connection is opened

#### Scenario: A JMAP arrival with an envelope
- **GIVEN** a JMAP account whose `jmap.hooks.on-message-add` notification names `$subject` and `$sender`
- **WHEN** a message arrives
- **THEN** both are filled from an `Email/get` of that email on a second session, opened on the first arrival a hook wants and kept

#### Scenario: An IMAP subject in encoded words
- **GIVEN** an IMAP account whose `imap.hooks.on-message-add` summary reads `$subject from $senderName`
- **WHEN** a message arrives whose ENVELOPE subject is `=?UTF-8?Q?R=C3=A9union?=` and whose sender is `=?ISO-8859-1?Q?Andr=E9?=` at `andre@example.org`
- **THEN** the notification reads `Réunion from André`, and `$sender` reads `André <andre@example.org>`

### Requirement: Ctrl+C is prompt on every path
`watch` SHALL install pimalaya-cli's `signal::Shutdown`: the first SIGINT (Ctrl+C), SIGTERM or SIGHUP SHALL request the shutdown, which the watch reads, and a second one SHALL end the process with 130. A requested shutdown SHALL be honoured within roughly a second on every path a watch can be waiting in: idling on a connection, sleeping between polls, backing off before a reconnect, or resolving an arrival's envelope. A watch sleeping between two polls or backing off, and the hook runner while no command runs, SHALL wake for the next round, the next command or the shutdown alone, never on a step of their own. No path SHALL wait on a server that has stopped answering: every network read SHALL be answered by carillon's host in slices of a second at most, each slice looking at the shutdown flag (see *A wait is ended by its host*). A request a DAV round, an IMAP envelope resolution, a command of an IMAP watch (an EXAMINE, a UID FETCH, the DONE ending an IDLE), a Microsoft Graph or a Google round sends SHALL fail once the server has sent nothing for 60 seconds, a JMAP request after 5 seconds, every read of a JMAP watch over the event stream, its requests included, after three of its pings and no less than 5 seconds, so a connection gone dead under the watch (a resume, a network change) is dropped and reopened as any failed round's is, rather than held until TCP gives up.

#### Scenario: Ctrl+C while resolving against a silent server
- **GIVEN** a watch resolving an arrival's envelope against a server that has stopped answering
- **WHEN** the user presses Ctrl+C
- **THEN** the read deadline expires, the flag is seen, and the watch ends rather than waiting for the transport's own timeout

#### Scenario: A DAV connection gone dead during a suspend
- **GIVEN** a DAV watch whose connection died while the machine slept, the server never answering on it again
- **WHEN** the next round sends its report
- **THEN** the report fails after 60 seconds of silence, and the round runs again on a fresh connection

#### Scenario: A DONE the server never completes
- **GIVEN** an IMAP watch whose server announces an arrival during IDLE, then never answers the DONE ending it
- **WHEN** 60 seconds pass with nothing from the server
- **THEN** the watch fails as a lost connection, keeps what it knew, and is reopened after its backoff, resuming from that state

### Requirement: A watch survives the change it reports
A watch SHALL keep working across the changes it reports. A connection a backend's own protocol closes as part of reporting SHALL be reopened before the next request rather than written into, which io-http's layer does for every HTTP backend, and a round that fails SHALL be retried once on a fresh connection before the session is given up, but for IMAP, whose watch loses its session at once and resumes from what it knew once reopened; JMAP retries it on a fresh session, silently. A round SHALL advance no state it did not complete, so running it twice reports nothing twice. A JMAP event stream SHALL be reopened with the id of the last event read (RFC 8620 §7.3), so a server keeping its events pushes what moved between two streams. A stream that sent nothing, its pings included, for three of the `ping` intervals it asked for SHALL be taken for dead and opened again, and so SHALL a stream the server ended; a stream lost on its connection SHALL lose the session, which resumes from what it knew once reopened.

#### Scenario: A JMAP event stream that closes after its state change
- **GIVEN** a JMAP account watching over the event stream, which the server closes after reporting one state change
- **WHEN** a message arrives
- **THEN** the round that follows runs on a fresh connection and fires the hook, rather than losing the session and re-baselining the change away

#### Scenario: A polling watch whose idle connection was closed
- **GIVEN** a JMAP account polling on an interval, whose server closed the connection while it slept
- **WHEN** the next round runs
- **THEN** it runs on a fresh connection the HTTP layer opens, and a round lost on the closed one is run again on a fresh session, silently, reporting what moved from what the watch knew

### Requirement: A JMAP account watches every domain it configures
The JMAP backend SHALL watch mail, contacts and calendar events, each under the collection key its domain uses (`jmap.mailbox`, `jmap.addressbook`, `jmap.calendar`), of which at least one SHALL be given. It SHALL fire `on-message-*` and `on-flag-*` for mail, `on-card-*` for contacts and `on-event-*` for calendar events, and SHALL NOT offer `on-task-*`, the JMAP calendars draft having no task type. A hook naming a domain the account configured no collection for SHALL be refused when the configuration is read, naming the hook and the key it would need. All the domains SHALL share one watch of io-pim's `pim_watch`, one session and one event stream, that being what JMAP offers over a protocol needing an account per domain: one `session-opened` names every collection, and a collection that does not exist loses the session of all. A mailbox SHALL be found by its exact name, then by its name ignoring case, then by its id or by the role a name such as `INBOX` names; an addressbook or a calendar by id, or by name ignoring case. Each collection SHALL be read when its session opens with its state first, so an item moving while it is listed and missing from the listing is reported by the first round rather than lost between the two, one the listing already holds reading as there before the watch (a card or an event so held may read as edited), then listed page by page, a page asking for no more than the server's `maxObjectsInGet` and 500; a listing whose count does not end at the `total` the server answered SHALL be read again from the start, and the session given up after three such listings. A round SHALL ask `/changes` again for as long as the server answers `hasMoreChanges`, so a batch the server splits fires every hook in one round, each answer applied whole before the next is asked for. The items an answer names SHALL be read through `/get` in calls of no more than the server's `maxObjectsInGet` and 500 ids each (RFC 8620 §5.1), so a batch larger than one call takes is read whole rather than refused with `requestTooLarge`. A server answering `cannotCalculateChanges` (RFC 8620 §5.2) SHALL NOT end the session nor take a new baseline that hides the gap: the collection SHALL be listed again, its state read first as when the session opens, and only what differs from the picture the watch held reported, an item never seen an arrival (with its envelope when the arrival hook wants one), one no longer listed a removal, a keyword moved a flag; a listing names ids and keywords only, so an edit of a card or an event the gap hides is not told.

#### Scenario: Changes the server can no longer calculate
- **GIVEN** a JMAP account watching `jmap.mailbox = "INBOX"`, whose server answers `Email/changes` from the watch's state with `cannotCalculateChanges`
- **WHEN** a message arrived meanwhile
- **THEN** `on-message-add` fires once for it, and the watch goes on from the state read before the listing

#### Scenario: Changes answered in pages
- **GIVEN** a JMAP account whose server answers `Email/changes` two ids at a time with `hasMoreChanges`
- **WHEN** three messages arrive before a round
- **THEN** that round fires `on-message-add` for all three

#### Scenario: More changes than one get takes
- **GIVEN** a JMAP account whose server declares `maxObjectsInGet` 2 and refuses a larger `Email/get` with `requestTooLarge`
- **WHEN** five messages arrive before a round
- **THEN** that round fires `on-message-add` for all five

#### Scenario: One account, three domains
- **GIVEN** a JMAP account configuring `jmap.mailbox`, `jmap.addressbook` and `jmap.calendar`
- **WHEN** a contact is edited
- **THEN** `jmap.hooks.on-card-change` fires, on the one session the three domains share

#### Scenario: A hook for a domain the account does not watch
- **GIVEN** a JMAP account configuring `jmap.mailbox` and `jmap.hooks.on-card-add`
- **WHEN** the configuration is read
- **THEN** it is refused, naming the hook and the `jmap.addressbook` it would need

#### Scenario: A mailbox larger than a page
- **GIVEN** a JMAP account watching a mailbox of 20,000 messages, on a server answering at most 500 ids per `Email/query`
- **WHEN** the session opens
- **THEN** the watch holds all 20,000, and a message arriving after its page was listed fires `on-message-add` on the first round

## REMOVED Requirements
