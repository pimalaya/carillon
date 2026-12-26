---
cairn: delta
change: an-item-asking-for-too-much
---

# Delta

Of spec/daemon.md.

## ADDED Requirements

### Requirement: An item asking for too much loses its own alarms alone
Whoever can put an event in the watched calendar decides how much work its alarms are. A watch SHALL give each item a million steps to be read, and as many each time its firings are listed, a step being what ical-rs counts its work in and a million of them some 50 ms at most. An item asking for more SHALL be logged at warn, naming it, and dropped until its body is read again; the other items SHALL fire on time and a shutdown SHALL be heard as if it were not there. Nothing else SHALL bound an item, neither how often it recurs nor how far its alarm is from it.

#### Scenario: A trapped event beside an ordinary one
- **GIVEN** a watched calendar holding an event with an alarm and `RRULE:FREQ=SECONDLY`, or an alarm with `REPEAT:4294967295`, and an event "Dentist" whose alarm fires at 08:45
- **WHEN** the clock reaches 08:45
- **THEN** the hook fires for "Dentist", one warn line has named the other item, and a SIGTERM stops the watch within a second

#### Scenario: An event every minute
- **GIVEN** an event with `RRULE:FREQ=MINUTELY` and an alarm at its start
- **WHEN** the firings of the next two days are listed
- **THEN** there are 2,880 of them

#### Scenario: An alarm long before its event
- **GIVEN** an event that does not recur, with a `-P500D` alarm
- **WHEN** its trigger is reached
- **THEN** the hook fires, its `$at` the start of the event

## MODIFIED Requirements

## REMOVED Requirements
