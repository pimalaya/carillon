---
cairn: delta
id: two-level-tests
---

# Delta

## ADDED Requirements

### Requirement: Two test levels (packaging)
Unit tests SHALL live in the closing `mod tests` of the file whose items they test. A failure policy carillon decides SHALL be a function those tests call with its inputs, never a peer they script: a socket read's next step, its slicing and its silence (`read_step`, `sliced`, `Silence`, `labelled` in src/app/net.rs), how an IMAP watch ends and the one retry of an envelope fetch (`watch_end`, `retried_once`), a polling round run again on a fresh client (`poll::retried`), how a JMAP event stream ends (`stream_end`), where a Gmail history listing resumes (`history_step`), and the code each backend reads from a refusal its library builds. Integration tests SHALL live under tests/ and run the built binary on local files, the OS and the live suites. A test file SHALL hold every helper it uses: no module is shared between test files, each live suite holding its own `live` module.
