# ADR 0036: A trail shows each seat and its host only what the engine queries return

## Status

Accepted. Builds on [ADR 0030](0030-message-delivery-is-a-fact-gated-by-a-send-hook.md), [ADR 0033](0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md) and [ADR 0034](0034-a-debt-is-a-step-its-seat-can-pay-now.md).

## Context

A seat run by an agent, and the host that seats it, need to see a live trail: which debts are open, which cases the seat may see, which messages reached it, which checks the world must answer, and which debts no seat can pay. Before this change the only way to see that was SQL over the trail file. A copy of the engine's rules in SQL, or in the CLI, drifts from the engine the first time a rule changes. An earlier admission query that restated the admission rule did exactly that.

## Decision

`telar show --trail T [--seat S] --json` prints one `telar.show/1` document ([schema](../design/telar.show.v1.schema.json)). `telar read --trail T --seat S --message M` records that the seat read a message.

1. **Every field comes from an engine query.** The seat view uses `seats`, `seat_view` (blind rule C decides the cases and their data), `seat_debts` and `seat_messages`. The host view uses `awaited_checks`, `debts`, `seat_debts`, `seat_messages`, `seat_cases`, `open_receipts` and `next_deadline`. The CLI only joins and prints them.
2. **An unseated debt is the part of a case debt that no active seat's `seat_debts` covers.** Two debts are the same when case, role, shape, subject, bound reason and seat label match. A state debt splits by the seat label its step requires, so a seat covers only the part its labels can pay. A variant is covered when some active seat's same debt lists it. The host view prints each case debt with its uncovered variants, and drops it when none are left. The CLI compares query results. It does not restate eligibility, labels or blindness.
3. **An ended seat is an active `case`- or `ancestor`-bound seat whose anchor case is closed or cancelled, whose `seat_cases` is not empty, and whose `seat_cases` are all closed or cancelled.** `all`- and `field`-bound seats are lasting and do not end when their current cases close. `seat_cases` returns the cases the seat's binding admits, by the same `seat_eligible_for_case` rule delivery and debts use.
4. **A seat's messages are the ones delivered or withheld to it.** The table keeps `withheld_from`, every seat a message was ever withheld from, apart from `withheld_seats`, the set a redelivery clears to settle its next attempt. So a seat that was withheld from and then closed keeps the row, and `read` gets the engine's own refusal. Only a delivered message carries its text. A withheld one shows that it was withheld, without its text. Each message carries its ack state and whether this seat read it.
5. **The table records reads per seat.** `stage_record_read` marks the reading seat on the message, so live and replayed tables agree. No new fact is added, and old trails replay unchanged.
6. **`read` finds the message's case in the seat's own messages and lets `record_read` decide.** A message never sent to the seat is refused as `UNKNOWN_MESSAGE`. Every other refusal is the engine's.
7. Deleted by [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md). The installation `telar.config.ts` imports is the only plugin.
8. **Waiting debt (2026-11-29; amended 2026-11-30 and 2026-12-07).** Each debt carries `waiting` (`true` or `false`), computed by the engine. A state debt is `waiting: true` when the case cannot advance without a seat acting: no open receipt deadline for another role can move the case, and — unless the role holds the case's pending bound, which blocks outgoing steps — no pending observed check or open child on an outgoing final or child-need step can move it. When a state has no such non-seat mover and can be moved by more than one role (such as an outcome in `closing` movable by `lead` or `user`), `waiting` is `true` for every role that can move it, so its seated mover is woken rather than stranding every role at `waiting: false`. A parent case's steps or cancellation do not count as moving a child. An unmet `parent` need on an open parent counts as an open case that can move the child only while the parent does not itself wait on this child: when an outgoing step of the parent's current state, not blocked by its bound, holds an unmet `children` need that matches the child's protocol and filter (also inside `any`), the need does not count, so the child's debt is `waiting: true` and its owner is woken, while the parent stays `waiting: false` because its open child can still move. An open answer-ack receipt debt is `waiting: true`, because only its addressed role can answer it.
9. **Seat brief (2026-11-30).** The seat view carries `brief`, computed by the engine query `seat_brief` ([ADR 0044](0044-feedback-to-agents-is-derived-from-the-spec-and-typed-guides.md)). It composes only the pieces declared for that protocol and role from the closed set (`you`, `owes`, `guide`, `asked`, `parentOrder`, `file`, `summary`), renders every guide template against visible case data at each case's pinned spec version, and scopes a lasting seat's brief to its open debts. The CLI prints `seat_brief` directly.

## Consequences

- A new engine rule reaches both views with no CLI change.
- The format is versioned. A field is added under `telar.show/1`, and a removed or renamed field needs `telar.show/2`.
- `show` replays the whole trail on each call. A pilot trail is small. A long-running host can cache later.
