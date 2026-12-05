# ADR 0056: A runner relays its seat's answers through the answer path

## Status

Accepted. 2026-12-05, outcome 12 of the telar 0.16.0 wave. Extends the runner report of [ADR 0046](0046-seat-runners-are-world.md). Keeps the seat verbs of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md).

## Context

A seat pays a debt only with `telar answer`, so a session that knows its answer has to shell out once per debt. A runner already reports what its session did, as `holder` and `work`, and the host records that report on the trail. A second way to admit an answer would be a second admission rule ([ADR 0040](0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md)).

## Decision

1. **A runner report may carry `answers`.** Each entry is `{ case, payload }`. `case` is any target `telar answer` takes (a case id, or an `f-` message id for an ack), and `payload` is the answer object.
2. **The host admits each relayed answer exactly as `telar answer` admits it, as the reporting seat.** Both call one function, `admit_as_seat` in `telar-std`. It resolves the debt, passes the send hook, and admits the shape. The host then submits the answer, in report order, before it records the report's `holder` and `work`.
3. **A refusal is a log line, never a report failure.** A refused answer changes nothing on the trail, except the entries `BOUND_REACHED` records, which `telar answer` also commits. It does not stop the answers after it. The host writes `seat <seat> relayed answer on <target> refused: <CODE>: <message>` to stderr. It also sets the reserved holder key `relayRefused` to the space-joined `<target>:<CODE>` of the report's refusals. A report with answers and no refusal removes the key, and a report without answers leaves it.
4. **A malformed report is refused whole.** A payload that is not a JSON object, an empty `case`, or a reported `holder.relayRefused` refuses the report as invalid runner output, and nothing in it is admitted.
5. **Only the nudge pass relays.** When the host ends a seat, it polls once more to record final `holder` and `work`. It ignores `answers` in that poll, because a seat that is ending owes nothing, and the same report was already relayed in the pass that closed its case.

## Consequences

- A runner can pay its seat's debts without `telar answer`, under the same send hook and shape rules.
- `relayRefused` on the seat's holder shows the last relay's refusals in `telar show` and on `seat-bound`.
- Relay is at most once, with `telar answer`'s semantics. The host has no answer id, so a repeated answer is admitted against whatever compatible debt is open, such as the case's next step of the same shape, and is refused with `DEBT_NOT_OPEN` only when none is. A runner reports each answer once and never resends it after the poll that returned it.
