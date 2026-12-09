# ADR 0068: telar wait and telar withdraw amend the verb set

## Status

Amended. User, 2026-12-09 (ideal experience P1, case `c-000842`). Amends the verb table of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and reuses the sender resolution of [ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) and [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §3.

## Context

When a seat cannot advance an open case until another open case finishes or an external observed check turns green, it previously had no engine-native way to record that dependency. Dependencies lived in ad-hoc protocol fields or notes, could form silent deadlocks, and left the host waking seats that were blocked on another case.

Separately, cancelling an open case from a protocol required either host-level `cancel` (which runs no protocol cleanup effects) or duplicating a withdraw step on every state of every protocol.

## Decision

### 1. Engine-native wait-for and `telar wait`

`telar wait <case> [--on <case>...] [--check <id> [--args <json>]] [--reason <text>] [--seat <seat>] [--as <role>] [--dry-run]` is a Seat verb.

1. **Sender resolution** matches `telar send` ([ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) §1): `TELAR_SEAT`, then the runner's declared identity, then `--seat`, or `--as <role>` for a manual role when no seat resolves.
2. **Preconditions.** The case must be open and the seat must hold an open waiting state debt on it (or be replacing its own active wait). Targets must be non-empty and unique. Each `--on <case>` target must exist and be open. Each `--check <id>` target must name a declared observed check whose arguments match its input schema and has not already passed in this visit.
3. **Cycle rejection.** The engine checks reachability across open wait targets, `casesEnded` needs, and `parent` needs before writing. Self-waits and any cycle are refused with `WAIT_CYCLE`.
4. **Trail facts and auto-clear.** Recording a wait writes `case-wait-recorded` (preceded by `case-wait-cleared` with `cause: "replaced"` when replacing an active wait). While a wait is active, the case's state debts report `waiting: false`, `awaited_cases` includes its open case targets, and `awaited_checks` includes its unmet check targets. When all targets settle (`case-closed`, `case-cancelled`, or `check-observed` with `ok: true`), the engine automatically writes `case-wait-cleared` (`cause: "settled"`) in the same batch. Taking a step clears an active wait with `cause: "step-taken"`; spec moves and bound-limit hits follow [ADR 0069](0069-active-waits-survive-spec-moves-and-record-true-clear-causes.md).
5. **`--dry-run`** runs the same checks and staging, prints `DRY_RUN <case>`, and writes nothing to the trail.

### 2. Protocol-level withdraw and `telar withdraw`

A protocol in `telar.spec/1` may declare an optional `withdraw` rule: `{ roles, states?, then, guide? }`. Omitting `states` allows withdraw in any non-final state. `withdraw.then` admits `record-data`, `emit-message`, and `call-action` effects with `$field`, `$literal`, `$seat`, and `$cause` references (refusing `open-child`, `cancel-children`, and `$answer`).

`telar withdraw <case> [--reason <text>] [--seat <seat>] [--as <role>] [--dry-run]` is a Seat verb.

1. **Sender resolution** matches `telar send` and `telar wait`.
2. **Preconditions.** The case must be open, the protocol must declare `withdraw` (else `WITHDRAW_NOT_ALLOWED`), the seat's role must be in `withdraw.roles` (else `WRONG_ROLE`), and the case's state must be allowed by `withdraw.states` (else `WITHDRAW_NOT_ALLOWED_IN_STATE`, carrying `withdraw.guide` when declared).
3. **Trail facts and cleanup.** Withdrawing writes `case-withdrawn` (defaulting `reason` to `"withdrawn"`), runs `withdraw.then` effects (with step `"withdraw"`), cancels all open descendants in post-order (`case-cancelled` + `child-ended`), and ends the case with `case-cancelled` (and `child-ended` if it has a parent) in one atomic batch. Any `call-action` requested by `withdraw.then` remains pending so the host executes cleanup actions after cancellation.
4. **`--dry-run`** runs the same checks and staging, prints `DRY_RUN <case>`, and writes nothing to the trail.

## Consequences

- Wait cycles are rejected before they enter the trail, and waits clear automatically in the same batch that settles their last target.
- Protocols declare withdraw policy and cleanup effects once per protocol instead of repeating a withdraw step on every state.
- `telar.spec/1` stays backwards compatible because `withdraw` is optional.
- `telar.trail/1` gains three additive fact kinds (`case-wait-recorded`, `case-wait-cleared`, `case-withdrawn`).
- `telar.scenario/1` gains `wait` and `withdraw` core inputs.

## Amended

[ADR 0069](0069-active-waits-survive-spec-moves-and-record-true-clear-causes.md) amends §1.4: a spec move (`case-moved`) keeps an active wait intact whenever all wait targets remain valid under the adopted spec, clears only waits whose check target is invalidated with `cause: "spec-moved"`, and clears waits on bound-limit hits with `cause: "bound-limit"`. Historical trails with legacy `cause: "step-taken"` clears inside `case-moved` or `bound-limit-reached` batches continue to replay unchanged.
