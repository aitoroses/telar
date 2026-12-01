# ADR 0053: A case telar opens for another case opens under it

## Status

Accepted. 2026-11-30, N7 for W66 D2, in which an area seat owns missed acks. Amends the `open` miss of [ADR 0031](0031-an-ack-is-a-debt-on-a-message-and-a-miss-is-judged-on-the-clock.md). Keeps [ADR 0027](0027-a-case-closes-only-when-its-children-have-ended.md) and [ADR 0049](0049-a-seat-binding-is-a-key-the-role-chooses.md).

## Context

A missed ack can open a case ([ADR 0031](0031-an-ack-is-a-debt-on-a-message-and-a-miss-is-judged-on-the-clock.md)). That case opened at the root. A role bound by `ancestor` owes only on cases below its key's protocol ([ADR 0049](0049-a-seat-binding-is-a-key-the-role-chooses.md)), so admission refused such a role on the miss protocol with `BINDING_ANCESTOR_ROOT`, and no area seat could own a missed ack.

The miss is the only case telar opens on behalf of another case. A child effect already opens a child. A host open, such as `telar open` or a source ([ADR 0047](0047-a-world-event-opens-a-case.md)), takes its parent from its caller.

## Decision

1. **A miss case opens under the case it serves.** Its parent is the nearest open case on the path from the message's case to the root, the message's case included.
2. **A receipt outlives its case, and so does its miss.** When every case on that path has ended, the miss case opens under the message's case. This is the only way a case gets a child after it ends. A close still waits for every open child ([ADR 0027](0027-a-case-closes-only-when-its-children-have-ended.md)).
3. **telar declares the child.** Admission adds each protocol that an `open` miss names to the `children` of every protocol, because a message can be sent on a case of any protocol. A spec does not list it.
4. **Replay reads the rule from the fact.** An `ack-missed` open with no parent was written before this decision, and replay re-stages its batch under the earlier rule. The `telar.trail/1` version is unchanged.

## Consequences

- An ancestor-bound seat can owe on a miss case.
- A case cannot close while its miss case is open, and a `children` need with no protocol named counts miss cases.
- The cases hash of a spec does not change. Admission derives the children after it hashes the authored JSON.
