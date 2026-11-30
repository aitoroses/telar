# ADR 0048: The trail records who worked, what it cost, and only what changed

## Status

Accepted. 2026-11-30, from the User's approval of the observability design ([telar#205](https://github.com/aitoroses/telar/issues/205)), following [ADR 0046](0046-seat-runners-are-world.md).

## Context

The trail recorded what the engine did: cases, steps, answers, messages and checks. It did not record the other half, which an installation needs to read its own vital signs: who held each seat (runner, model, account), what each piece of work cost, and nothing on a pass where nothing happened. Before this, model, account and runtime were `null` in every measure row, cost lived only in Claude Code's and `bb`'s own stores, and idle `clock-advanced` facts were 73% of a live trail.

[ADR 0046](0046-seat-runners-are-world.md) made every runner return one `Report {ref, state, labels?, work?}` (its `labels` now named `holder`, [telar#218](https://github.com/aitoroses/telar/pull/218)) and put readings in the trail. This ADR fixes where the host writes them.

## Decision

### 1. F1: who holds a seat is its `holder`

- `seat-bound` gains an optional `holder`: a map of non-empty string keys to non-empty string values. The well-known keys are `runner`, `model`, `effort`, `account`, `runtime` and `thread`. `telar-core` stores it and never reads it.
- `holder` is not `labels`. `labels` are authority: the role declares them and an answer need can require one ([ADR 0029](0029-a-seat-label-is-a-source-of-authority.md)). A runner's report must not grant authority, and a thread id or model name is not a label value (`^[a-z][a-z0-9-]*$`).
- After each `wake` and `poll`, the host merges the report's `holder` into the seat's holder on the trail. A key the report omits keeps its last value, because absent means unknown, not removed.
- A change is a new `seat-bound` for the same `seat_id`, with the same `role`, `binding` and `labels`. The engine writes it only when the holder changed. Replay refuses a later `seat-bound` that changes anything but the holder, changes nothing, or names a closed seat.
- `seat-bound` may repeat for one seat when its holder changes. A reader attributes a fact to the holder as of that fact (the newest `seat-bound` for the seat with `seq` ≤ the fact's `seq`), never to every `seat-bound` and never to the latest. A lease that moves a seat to another account must not move its earlier acts with it.

### 2. F2: what a piece of work cost is `work-recorded`

- One new fact kind, `work-recorded {seat_id, work_id, started_at, ended_at, readings}`, written from each `Report.work` entry.
- `readings` are named exact numbers the runner reported (`tokens.input`, `tokens.output`, `tokens.cacheRead`, `tokens.cacheWrite`, `usd`, `durationMs`). Unknown means absent, never `0`. A runner with no usage, such as `bb` today, reports work with no readings or no work at all.
- **The trail is the check.** The engine writes `work-recorded` only when `(seat_id, work_id)` is not already on the trail, and replay refuses a second one. The host keeps no list of recorded work, so a crash between the runner's answer and the write, or a runner that reports the same work on every poll, still records each piece of work once.
- `case_id` is `NULL`. Work belongs to a seat, and goes to what that seat is bound to: a case, a field value, an ancestor, or the whole installation. Only work of a seat bound to a case is work on that case, so a lead's or a chief of staff's work is not usd per outcome.
- A scenario feeds a runner report with the `runner-report` input, so an installation proves its cost measures with `telar test` and a fake runner. The host and the scenario runner apply a report through the same function in `telar-std`.

### 3. F4: an idle pass writes nothing

As decided in [ADR 0038](0038-telar-runs-the-queries-an-installation-declares.md) and shipped in [telar#215](https://github.com/aitoroses/telar/pull/215): the host advances the engine clock to wall time without a fact, and records `clock-advanced` only when a deadline is due. Replay stays exact.

### 4. One rule over all three

The trail records a fact only when something changed: a new holder, new work, or a due deadline. A pass that changes nothing leaves the trail as it was.

## Consequences

- `telar.trail/1` gains an optional field and a fact kind, so it stays version 1. `Fact::KINDS`, the JSON Schema and [docs/reference/trail.md](../reference/trail.md) list `work-recorded`.
- Measure queries read `$.holder.model`, `$.holder.account` and `$.holder.runtime` as of each act, and sum `$.readings.usd` from `work-recorded`. Guild's measure catalog moves from `$.labels.*` to `$.holder.*` as of the act when its pin moves past this change (telar-guild#8).
- `telar.scenario/1` gains the `runner-report` input.
