# ADR 0035: An installation proves its protocols can move by exploring from its scenarios

## Status

Amended.

Accepted. Remaining implementation is tracked in [telar#132](https://github.com/aitoroses/telar/issues/132).

## Context

Four of guild T8's six defects were liveness (B1, B2, N2, L1), found by hand in readings. telar's explorer checks "every case can end" only on telar's own test specs. R1 ([ADR 0034](0034-a-debt-is-a-step-its-seat-can-pay-now.md)) made a debt mean payable now, and R2 refuses statically unpayable authorization at admission. Neither can see a world-dependent stranding, such as a split with zero parts.

## Decision

1. `telar scenario explore <scenario> --depth N [--max-states M] [--strict-payloads] [plugin flags]` starts from the world a scenario reaches. It applies every action the engine's own queries generate: answers to shown debts, observations of awaited checks, advancing to the next deadline, reads from every delivered seat, and seating a role for each payable debt variant that no active seat's debts cover. Answers come from every active seat, and the seated role holds the label that the payable step names, both read from the engine (`seat_debts`, `payable_answer_needs`).
2. It reports three properties:
   - **P1:** no open case lacks every way to move: a shown debt, an awaited check, an open child, an open receipt with a deadline still ahead or a delivered seat that can read it, or an active eligible seat that can send a message one of its steps needs (`message_moves`). Until A7 sends that message in PR 2, P1 counts the send as a way to move without taking it.
   - **P2:** every shown debt, paid with a payload the installation accepted before or a generated valid one, is accepted. The exemptions are a computed check that evaluated false, and a gap in generated payloads.
   - **P3:** every committed batch is equal live and on replay, checked before the next action or seating: cases, seats, availability, debts, seat debts, open receipts, awaited checks and extension observations. A batch that hits a step bound is committed, so it is checked and its pending-bound world is explored.
   - A move is a candidate that admission itself accepts: every shown debt variant, seating and send above is one that `Engine::admission` accepts for that seat, case and variant or message kind, running submission's own checks in submission's order and stopping only at the payload's shape and validators ([ADR 0034](0034-a-debt-is-a-step-its-seat-can-pay-now.md)). So a send that a locked bound refuses, or a variant that another answer need of its step refuses, is not a way to move, and P1 reports its case.
3. A world is its trail. The explorer reopens each world by replay over `MemoryTrailStore`. Plugins run live on each new edge and never on replay.
4. The command writes no trail outside memory. It is a check, not a runner of real work. It prints a `telar.explore.v1` report and exits 0 with no violation, 1 on a violation, and 2 on bad usage or a seed scenario that does not pass.

## Consequences

- An installation runs it in CI over its scenarios. A violation names its path as scenario-style steps that become a failing scenario once their engine ids are replaced by aliases.
- The search is bounded and starts only from worlds the scenarios reach. A branch that needs specific data stays unexplored unless the scenarios hold a payload for it. Payloads are banked by protocol, state, role, shape and variant, an ack's shape coming from its message kind. The report lists each debt variant without one as a gap, with the number of worlds that show it, and counts each refused answer under `exemptions` by code until PR 1b classifies them. Each violation counts the worlds that show it once and names every case it strands.
- Seating stands in for "the installation seats someone", so any declared role with a payable debt is seated. A case that only another role can answer is therefore not stranded. P1 finds only cases that no role could move. Guild T9 P1's shape (a `missed-ack` case for `lead` that only `chief-of-staff` answers) is not reported, and the `missed-ack-for-lead` fixture shows that.
- `crates/telar-core/tests/explore.rs` stays the engine's own oracle-based check.

## Amended

[ADR 0054](0054-explore-starts-from-every-batch-of-the-seed.md) starts explore from every committed batch of the seed, not only from the world the scenario reaches, and counts each distinct world once.

On 2026-12-06 the User (Aitor) ordered explore's liveness to follow every awaited-case edge (telar outcome c-000343). P1 counts an open child or an awaited case as a way to move only when that case can itself move. Liveness is one fixpoint over every awaited-case edge, the parent need ([ADR 0027](0027-a-case-closes-only-when-its-children-have-ended.md#amended)) and `cases-ended` alike: a case whose current-state steps await open cases is live once any case it awaits is live, and a parent is live through an open child that awaits no case or is live. Cases that wait only on each other are stranded.
