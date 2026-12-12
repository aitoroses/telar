# ADR 0079. A paid ACP turn is identified by seat and ordinal and recovered exactly once

## Status

Accepted. 2026-12-12. Amends §§3–4 of [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) for #544, under [ADR 0048](0048-the-trail-records-who-worked-what-it-cost-and-only-what-changed.md), [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md), [ADR 0076](0076-runtime-grants-commit-before-launch.md) and [ADR 0078](0078-a-host-pass-never-waits-on-a-running-turn.md).

## Context

ADR 0071 §3 records a turn's `work-recorded` fact, then saves `seats/<seat>.json`, then the turn record. A crash between those writes left a seat that either relaunched a paid prompt whose result the trail already held, or stopped on a turn that had ended. A turn's work ID is `<session>:turn-<N>`, with the seat ID when the session is unknown and N the seat's `completedTurns` plus one. A stale or defaulted counter, a renamed account with no known session, or a profile rotation could rebuild an ID that was already used. The engine treats a used ID as a duplicate and records nothing, so the charge of the new prompt was lost without an error (c-000412). Earlier recovery guessed a past result from the next profile, a saved cursor or a matching `:turn-N` suffix, and adopted unrelated work as a completed turn.

## Decision

**D1. A paid attempt is identified by its seat and checked ordinal.** Its ordinal is N = `completedTurns` + 1. Its immutable work ID is the session the adapter opened and prompted, or the seat ID when it has none, followed by `:turn-N`. A session that `runtime:outcome` names does not change it. Only the checked trail decides whether a turn was committed, across all of the seat's sessions, whatever the profile order, saved cursor or local state says. A fact proves turn N of a seat only when it is that seat's `work-recorded` with a profile and an outcome, and its ID is byte-for-byte the canonical ID rebuilt from the fact's own session (or seat) and a positive N. A suffix alone proves nothing. Attach work and polled-runner work are never a completed ACP turn, but their IDs stay occupied. The number of facts is never the counter. The store reads one seat's checked work (`SqliteTrailStore::read_seat_work`) only at launch, at settlement and in exceptional recovery, never on a warm idle pass. Before a turn is admitted, and again after `runtime:start` and before the seat is marked `Working`, the host refuses with `COMPLETION_CONFLICT` a counter that cannot advance, two sessions claiming one ordinal, a committed ordinal at or above N, and a next ID already on the trail for any known session or the seat fallback. The worker carries the occupied IDs for N and compares the actual ID after `session/new` or `session/load`, and on a reused live adapter, before `session/prompt`. A refusal is never a failed outcome: the host prices nothing, records no work, does not advance the counter or fail over, and returns a grant only when the adapter's exit is proven.

**D2. Released state is repaired only from the exact committed fact.** This release reads `SeatRunnerState` and `TurnRecord` as released, including absent fields and the legacy `runnerRef`, with no staged file. A missing `completedTurns` still reads as zero, and D1 then blocks reuse (F7). Only an ACP seat with runtime provenance is repaired, after its launch exit is proven and before the lease is released or the next profile is chosen. A seat that is `Working` at count C with no turn in flight matches a unique committed C+1 that has its launch record: the woken record told `turn:C`, or a projection of that record that an interrupted repair already wrote. On a cold open, a seat that is idle at N with a woken record told `turn:N−1` matches a unique committed N. A repair never appends, reprices, selects another profile or calls `runtime:outcome`. It writes the turn first and the seat state last, so a repair interrupted between them gives the same result when it runs again. `done` and `cancelled` keep the woken launch record with the fact's session. `asked` records `asked` at `turn:N`. `failed` and `limited` become retryable with the original session and keep the seat's cooldowns, runner errors and lease deadline. The repair never invents a usage figure or a provider's `Retry-After`. The state records `Idle` at the absolute N, the fact's profile session and no in-flight cases. With no qualifying commit, the launch was interrupted. The seat stays `Working` through a capacity wait, a hold or another crash until it is admitted again, and normal actionability, idle stops, backoff, cooldown and grant rules still apply, so a stale `Working` flag alone never bypasses an idle stop. Unrelated `other:turn-N` work does not block it (F9). Each of these is a contradiction:

- A missing launch record, or a turn record that names another seat.
- A projected record whose phase the committed outcome does not explain. Only `asked` explains `asked`, and only `failed` or `limited` explains a retry.
- A seat idle at N with a woken record told `turn:N−1` and no canonical N.
- A later committed ordinal, or another session saved for the fact's profile.
- A `limited` fact whose profile cooldown was not saved after its launch, with or without a machine grant.

A contradiction blocks the seat with `COMPLETION_CONFLICT`. The host saves the diagnostic as `completionConflict` in the seat state and changes no other file, charge or grant. Launch, grant release, displacement and the closed-seat sweep honour the block. Each pass that would act on the seat checks the evidence again and clears the block once the evidence agrees. Other seats progress.

**D3. A collected paid result is staged before it is resolved.** Before the host resolves a collected result, it creates a private, versioned `Resolving` record at `completions/<seat>.json` that no other process may already hold. It then atomically replaces that record with a checked `Ready` result before any completion effect. `Ready` is the durability boundary. `Resolving` alone keeps the seat blocked and never permits a second paid prompt.

**D4. One settlement applies a `Ready` result exactly once.** It validates `Ready`, commits or verifies exactly one matching charge, applies absolute private effects, settles a releasable grant after exit proof, and removes `Ready` last. Each step accepts its own already-applied result. On a contradiction the host keeps the evidence, blocks the seat and reports `COMPLETION_CONFLICT`.

**D5. Effects derive from the launch, scheduling from the present.** Turn and retry effects derive from the immutable launch evidence. Only later scheduling reads refreshed work and current profile eligibility. Recovery never selects another account to identify a prior charge. The ACP idle decision of c-000435 stays separate, and the bb and polled retry paths keep their exact digest checks.

This release ships D1 and D2 on the existing completion path and emits no staged record. D3–D5 ship together with their lifecycle guards in the next release, c-000442.

### Trust model

The host trusts its private state under `host.lock` and the per-seat lock `seats/<seat>.lock`: `seats/<seat>.json`, `turns/<seat>.json` and, from D3, `completions/<seat>.json`. Every replacement is atomic in the same directory, and every trail write is a local SQLite transaction. The model covers process crashes, I/O errors, interrupted repair and conflicting evidence. It does not cover the loss of the storage, or arbitrary coordinated rewriting of trusted state (for example editing both the trail and a seat file to agree). Invalid or unsupported input is never read as absent. It blocks the seat.

### Crash matrix

| Crash point | What the next host finds | What it does |
|---|---|---|
| Before `Working` is saved | Idle, old turn record | Normal scheduling |
| After `Working`, before the turn record | `Working` at C, record not told `turn:C` | No C+1 commit: launch again under normal rules. A C+1 commit: `COMPLETION_CONFLICT` |
| After the turn record, before the prompt | `Working` at C, woken `turn:C`, no C+1 | Launch again on the saved session, once admitted |
| After the prompt, before the trail commit | `Working` at C, woken `turn:C`, no C+1 | The same. The provider may have charged a prompt the trail never saw. D3 closes this window. |
| After the trail commit, before the seat state | `Working` at C, woken `turn:C`, unique C+1 | D2 repair: turn first, then `Idle` at C+1 |
| After the seat state, before the turn record (cold open) | `Idle` at N, woken `turn:N−1`, unique N | D2 repair: only the missing turn effects |
| After a `limited` seat state, before its cooldown | `Idle` at N, cooldown older than the launch | `COMPLETION_CONFLICT`: the deadline is unknown |
| During a repair, after the turn write | `Working` at C, projected record, unique C+1 | The same repair, with the same values |
| Any point with two claims, a later ordinal, another session or no canonical N | Conflicting evidence | `COMPLETION_CONFLICT` saved in the seat state, nothing else changes |

From D3 on, the window before a durable result can only prove an existing commit or an interrupted launch. An exclusive `Resolving` record comes before resolution, and a staging error blocks the seat. Its atomic replacement by a checked `Ready` is the durability boundary. Settlement appends only after validation. After an uncertain commit it checks the trail again, and after a commit it verifies without charging again. It repeats the absolute state, turn, error and notice effects from the launch evidence, keeps cooldowns, keeps the exit proof, returns the recorded grant idempotently and removes `Ready` last. Under D5, a `limited` result keeps every per-profile deadline and the next attempt follows refreshed routing. A `failed` result keeps its backoff, and only new debt or a new unread message bypasses it.

## Consequences

A restart can no longer relaunch a paid prompt that the trail already holds, and no prompt reuses a committed ID. A seat that a restart left `Working` or half-saved converges to the state its committed turn implies, after any number of further restarts. A seat whose evidence disagrees stays blocked with a specific diagnostic until the User resolves it, and the other seats keep running. A result held only in memory when the host crashed cannot be recovered until D3 ships. Warm idle passes still read no seat history.
