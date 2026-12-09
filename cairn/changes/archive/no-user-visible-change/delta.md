---
cairn: delta
change: no-user-visible-change
---

# Delta

## MODIFIED Requirements

### Requirement: The daemon owns the connection lifecycle (daemon)
Credentials, a proxy password included, SHALL be resolved per attempt rather than held. Adds the scenario *A proxy password for each connection*. Removes "a proxy password with its backend's TLS and proxy tables once per session and the account's credential for each connection".

### Requirement: An alarm hook templates against its firing (daemon)
Adds back: "The notification of an `AUDIO` alarm SHALL ask for the freedesktop sound `alarm-clock-elapsed`."
