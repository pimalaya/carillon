---
cairn: delta
change: dav-and-google-on-endpoints
---

# Delta

Of spec/packaging.md.

## ADDED Requirements

## MODIFIED Requirements

### Requirement: Carillon is an io-free host
carillon SHALL run every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople, io-maildir, io-pim and pimalaya-config on one catalogue declared with io-free's `app!` (src/app.rs), and SHALL name no std client of a family crate under src/. The network SHALL be carillon's net module over io-net-std, built from the backend's `tls` and `proxy` tables as pimalaya-config's `profile_view` projects them; the environment, the files and the programs the std host of their domain (io-env-std, io-fs-std, io-process-std), IMAP's randomness io-random-std, the clock carillon's time module with a network backend and io-time-std's otherwise, and the notifications io-notify-dbus on Linux and the BSDs, io-notify-rust on macOS and Windows. The catalogue SHALL declare an events module taking io-pim's `PimEvent`, handing each to the sink its run set. Every network backend SHALL open its sessions through an io-pim endpoint over its library's binding (`ImapPimConfig`, `JmapPimConfig`, `CaldavPimConfig`, `CarddavPimConfig`, `MsgraphPimConfig`, `GmailPimConfig`, `GcalPimConfig`, `GpeoplePimConfig`), the Maildir backend reading its store from `MaildirPimConfig`, and SHALL call their library's extension traits on the session the endpoint keeps; the IMAP and JMAP watches SHALL be io-pim's `pim_watch` over their binding. The DAV backends SHALL give their binding the pinned home set, or else the server, as its home set, so that opening the session sends nothing and carillon discovers the home set itself, only for a collection that needs it; they SHALL run io-webdav's coroutines through its session, addressing collections by path, an href a server returns asked of the configured server under its path alone. An `App` SHALL be built per connection from its backend's view and dropped with it, but for the IMAP and JMAP watches, whose app lives for one run of `pim_watch` and builds its view again at each connection. The pimdir backend SHALL keep io-pimdir 1.x's reader, which is no io-free coroutine. A build SHALL hold one version of each family crate.

#### Scenario: No std client in the sources
- **GIVEN** the sources of carillon
- **WHEN** `grep -rn ClientStd` runs over src/
- **THEN** it prints nothing

#### Scenario: One version of each family crate
- **GIVEN** any feature set the CI `features` job builds
- **WHEN** `cargo tree -d` runs
- **THEN** it names no io- crate and no pimalaya- crate twice

## REMOVED Requirements
