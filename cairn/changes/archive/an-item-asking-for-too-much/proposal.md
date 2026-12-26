---
cairn: change
id: an-item-asking-for-too-much
status: landed
created: 2026-12-26
---

# An item asking for too much

## Why

One event can hold `watch` for ever. An `RRULE:FREQ=SECONDLY`, or an alarm repeating four billion times, keeps the firing thread inside ical-rs with the book of the account locked: every other alarm of the calendar is lost, and a SIGTERM is not heard. Anybody who can put an event in the calendar can do it, an invitation the provider files by itself included. The audit of 2026-12-26 proved it, on 1.0.0 as well.

Its own repair bounded the occurrences and the alarms of an item before asking ical-rs for the firings, and its second reading refuted it: four events within every bound still took minutes, or all the memory, and a sound event lost the alarm set 500 days before it. The work has to be counted where it is done.

## What

- ical-rs counts its work in steps and gives up once none is left (its change work-counted-in-steps).
- An item has a million steps to be read, and as many each time its firings are listed. Past them it is logged and dropped until it is read again.
- ical-rs gives the occurrence each firing counts from, so what a hook is told of it no longer takes a second walk, which stopped 400 days after the alarm.

## Out

- One budget for the whole calendar. It was written, then dropped: some 18,000 trapped events are needed to hold the watch as long as the grace window, and items sharing a budget can starve each other, which is the defect again.
