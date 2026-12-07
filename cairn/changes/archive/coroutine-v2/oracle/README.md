---
cairn: change
id: coroutine-v2
part: oracle
---

# The oracle of coroutine-v2

tests/oracle.rs runs the binary `CARILLON_ORACLE_BIN` names through one fixed list of commands and writes a record per case under `CARILLON_ORACLE_OUT`; two binaries are compared with `diff -r`. oracle-8345218/ beside this folder is master's record.

The vendor legs (Microsoft Graph, Gmail, Google Calendar, Google People) reach their fixed origins through tools' `responder`, copied from cardamum's oracle: a loopback HTTP `CONNECT` proxy ending TLS with a CA of its own and answering routes.json, which the accounts reach through `proxy.url` and trust through `tls.cert`. `CARILLON_ORACLE_RESPONDER` names its binary.

```sh
nix develop --command cargo build --manifest-path cairn/changes/archive/coroutine-v2/oracle/tools/Cargo.toml
CARILLON_ORACLE_RESPONDER=.../responder CARILLON_ORACLE_BIN=.../carillon CARILLON_ORACLE_OUT=runs/new \
  nix develop --command cargo test --test oracle -- --ignored --test-threads 1
diff -r cairn/changes/archive/coroutine-v2/oracle-8345218 runs/new
```
