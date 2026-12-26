---
cairn: delta
change: the-app-catalogue
---

# Delta

## ADDED Requirements

### Requirement: The TLS provider is io-free-hosts' (packaging)
The `rustls-ring`, `rustls-aws` and `native-tls` features SHALL forward to io-free-hosts alone, no protocol library carrying a TLS feature, and `vendored` SHALL forward to io-free-hosts and io-pimdir. A backend feature SHALL build alone with a provider, and `maildir` with none.

## MODIFIED Requirements

### Requirement: Carillon is an io-free host (packaging)
carillon SHALL run every coroutine of io-imap, io-jmap, io-webdav, io-msgraph, io-gmail, io-gcal, io-gpeople, io-maildir and pimalaya-config on one catalogue declared with io-free's `app!` (src/app.rs), and SHALL name no std client of a family crate under src/. The network SHALL be carillon's net module over io-free-hosts' `net::std`, built from the backend's `tls` and `proxy` tables as pimalaya-config's `profile_view` projects them; the environment, the files, the programs and the notifications io-free-hosts' modules. The backends SHALL call their library's extension traits on that catalogue, IMAP's watch handing its opening and its changes to a module of carillon's own, and the DAV backends SHALL run io-webdav's coroutines through its session, addressing collections by path, an href a server returns asked of the configured server under its path alone. An `App` SHALL be built per connection from its backend's view and dropped with it. The pimdir backend SHALL keep io-pimdir 1.x's reader, which is no io-free coroutine. A build SHALL hold one version of each family crate.

### Requirement: The daemon owns the connection lifecycle (daemon)
Adds: a proxy password SHALL be resolved with its backend's TLS and proxy tables once per session, the account's credential for each connection.

### Requirement: An alarm hook templates against its firing (daemon)
Removes: "The notification of an `AUDIO` alarm SHALL ask for the freedesktop sound `alarm-clock-elapsed`."

### Requirement: A wait is ended by its host (daemon)
The host is carillon's catalogue: its net module slices the reads and labels a silence, its time module ends an IMAP watch's sleep.

## REMOVED Requirements

### Requirement: The TLS provider is pimalaya-stream's (packaging)
Replaced by *The TLS provider is io-free-hosts'*.
