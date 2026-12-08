# ADR 0067: Stuck seats re-wake with capped backoff and notify a configured role

## Status

Accepted. 2026-12-08, amending [ADR 0046](0046-seat-runners-are-world.md).

## Context

Previously, marking a seat `Stuck` (after a single re-wake ended with unchanged work, or after three consecutive identical wake failures) was terminal for that work digest: `telar host` never woke the seat again unless its work changed or someone outside `telar` intervened. When an agent ended a turn while waiting for background work to finish, or after a transient provider outage, the seat stayed permanently silent even after the underlying work became ready.

At the same time, [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) keeps installation-specific roles and workflows out of `telar`, and [ADR 0046](0046-seat-runners-are-world.md) §5 keeps conversational transcripts out of `trail.sqlite`.

## Decision

### 1. Non-terminal stuck seats with capped backoff re-wakes

- Entering `Stuck` (turn-stalled after re-wake or 3 consecutive identical wake failures) schedules an elapsed-time re-wake deadline (`nextWakeAtMs`) tagged with the host's clock origin (`wakeClockOrigin`) using `seating.stuck.backoffMs` (non-empty, non-decreasing positive millisecond intervals; default `[600_000, 1_200_000, 2_400_000]` ms: 10, 20, 40 minutes, capped at the final interval). If a persisted deadline comes from a different clock origin (a restart or separate `telar host --once` process), the host re-arms the interval from the new origin rather than comparing across origins or treating wall-clock UTC jumps as elapsed time.
- A stuck seat is never woken while busy or while a previous stuck re-wake turn is still in flight. Once idle, not in flight, and at or past its deadline:
  - A turn-stalled stuck seat receives a `stuck-rewake` tell (`continuing: true`), stays `Stuck`, increments its re-wake count, and waits for the turn to complete before scheduling the next backoff interval.
  - A wake-failure stuck seat retries its original tell kind (`work`, `standby`, or `rewake`); a successful wake exits `Stuck` and clears its error, while a failed retry stays `Stuck` and schedules the next backoff interval.
- Clearing the seat's work or changing its work digest exits `Stuck` immediately on the next pass, resetting the backoff counter, error, and notification state.
- Legacy `told/<seat>.json` files already in `Stuck` without a scheduled deadline schedule their first backoff re-wake and supervisor notice on the first idle pass after upgrade.

### 2. Optional `RunnerReport.lastReply` in local host state only

- `RunnerReport` gains an optional `lastReply?: string` field (allowed by `checkRunner`; empty or whitespace-only values are ignored).
- `telar.std/runner/claude-code/1` populates `lastReply` from the non-empty `result` string in `claude --output-format json`.
- The host persists a length-capped copy (2,000 characters) on local `SeatRunnerState` (`seats/<seat>.json`), preserving the prior value when subsequent polls omit `lastReply` and clearing it when a thread ends under a seat.
- Consistent with [ADR 0046](0046-seat-runners-are-world.md) §5, `lastReply` is never written to `trail.sqlite` or published in `telar.show/1`.

### 3. Generic `seating.stuck` configuration and supervisor notification

- `Seating` gains an optional `stuck?: StuckSeating` object (`{ notifyRole?: string; backoffMs?: readonly number[] }`), shallow-merged by `mergeSeating` so an installation can declare `notifyRole` once in `defineInstallation({ seating })` while teams override either field in `telar.config.ts`.
- `telar check` refuses unknown keys in `seating.stuck`, empty, non-positive, or descending `backoffMs` entries, or a `notifyRole` that is unknown, marked `manual: true`, not bound `by: "all"`, missing an effective runner, or failing runner option validation.
- After per-seat passes complete, if `seating.stuck.notifyRole` is set, the host collects active stuck seats not yet notified for their current digest (excluding `notifyRole` itself and seats whose work cleared during the pass), skips while `notifyRole` is busy, lazily binds `(notifyRole, all)` if unseated, and sends one batched wake (`continuing: true` when a ref exists) naming each stuck seat, its role, thread, reason or error, waiting debts, unread messages, last reply, and next backoff interval.
- Delivery is at most once per stuck work digest, and repeated notification wake failures are capped at the standard wake failure limit (3).

## Consequences

- Stuck seats recover automatically once background work or transient runner errors clear, without external intervention.
- Installations opt into stuck-seat supervision declaratively via `seating.stuck.notifyRole` with zero installation-specific concepts in `telar`.
- `formal/host-nudge/HostNudge.tla` replaces the terminal `~toldWhileReported` assertion with `StuckBackoffGated` safety and `StuckEventuallyRewakes` liveness.
