# ADR 0072: telar ask amends the verb set

## Status

Accepted. 2026-12-12. Amends the verb table of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and builds on [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md).

## Context

Under [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md), seats execute turns behind `RuntimePlugin` with `TurnOutcome` carrying an `"asked"` variant and `work-recorded` recording `outcome: "asked"`. Until now, seats had no generic CLI verb to stop their active turn and ask the User a question independent of any runner or surface adapter.

Recording questions through a side signal file outside the trail would introduce a second communication channel alongside the trail. Keeping the trail as the single source of truth lets the host detect a seat's question during an active ACP turn and lets `telar status` and future `SurfacePlugin` adapters project the User's inbox directly from the trail.

## Decision

### 1. The `telar ask` Seat verb

`telar ask <question> [--json]` (or `telar ask --file <path> [--json]`) is a Seat verb.

1. **Seat context.** `telar ask` requires a valid `TELAR_SEAT` seat context pointing to an active seat on an existing trail. Missing `TELAR_SEAT` is refused with `NO_SEAT`; malformed seat addresses refuse with `INVALID_SEAT`; unknown or closed seats refuse with `UNKNOWN_SEAT` or `SEAT_CLOSED`; a foreign `-i`/`--instance` refuses with `SEAT_VIEW_REFUSED`.
2. **Question validation.** Question text comes from the positional `<question>` argument or `--file <path>` (mutually exclusive). Trimmed question text must be non-empty; blank or missing text is refused with `EMPTY_QUESTION` without writing to the trail.
3. **Trail recording.** `telar ask` appends an `extension-observed` fact on the trail at point `input:telar.ask` carrying the seat id, role, active case ids, trimmed question text, and timestamp, with no side signal file. On success it prints `ASK_RECORDED <seat> <id>` (or the question JSON object with `--json`).

### 2. Active ACP turn cancellation and `asked` outcome

1. **Host detection and cancellation.** While `session/prompt` is in flight for a runtime seat, the host polls the trail for a new `input:telar.ask` entry from that seat. As soon as one appears, the host sends an ACP JSON-RPC 2.0 notification (`session/cancel` with `sessionId`) once so the agent stops promptly. The host also checks the trail once after `session/prompt` completes so questions written immediately before turn exit are never missed.
2. **Turn outcome and accounting.** The host passes the recorded question (`asked`) into `runtime:outcome` (`acpRuntime.outcome`). Whenever `asked` is non-empty, `acpRuntime.outcome` classifies the turn as `{ kind: "asked", session, question, usage, costUsd }` even when ACP `stopReason` is `"cancelled"`. The recorded `telar ask` on the trail is authoritative: once the host detects and cancels for it, the host records `work-recorded` with `outcome: "asked"`, `profile`, `session`, and any usage and USD cost returned by `runtime:outcome` even if a custom runtime ignores `asked` or returns a non-`asked` outcome, keeping the question in the User's inbox and shutting the agent process down cleanly (`idle`, zero lingering processes).
3. **Wake pausing and resumption.** The host marks the seat's turn record in phase `asked` on the current work digest so subsequent passes over unchanged work do not re-wake the seat. Once the seat's work digest changes, the host resumes normal waking; completing a subsequent non-`asked` turn or closing the seat clears the open inbox item.

### 3. User inbox projection

The User's inbox is projected directly from the trail: open `input:telar.ask` entries for active seats that have not been superseded by a subsequent non-`asked` `work-recorded` turn or `seat-closed` fact. `telar status --json` exposes each instance's open questions under `instances[].inbox` (omitted when empty so existing `telar.status/2` documents remain unchanged), and `telar status` renders them under `inbox` lines.

## Consequences

- Any runtime seat can ask the User a question with one verb (`telar ask`) without runner-specific dialogs or side signal files.
- The trail remains the sole channel between seats, the host, `telar status`, and future `SurfacePlugin` adapters, while `telar-core` stays untouched.
- Turns that end via `telar ask` record exact `outcome: "asked"`, profile, session, token usage, and USD cost on the trail and leave zero lingering agent processes.
