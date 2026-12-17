# ADR 0072: telar ask amends the verb set

## Status

Accepted. 2026-12-12. Amends the verb table of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and builds on [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md).

Amended in place 2026-12-12 for telar#544. A question now stays open until the User answers it with the Operator verb `telar reply` (§4). The old rule, where any later non-`asked` turn cleared a question, is gone. That rule recorded no evidence that anyone had answered.

## Context

Under [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md), seats execute turns behind `RuntimePlugin` with `TurnOutcome` carrying an `"asked"` variant and `work-recorded` recording `outcome: "asked"`. Until now, seats had no generic CLI verb to stop their active turn and ask the User a question independent of any runner or surface adapter.

Recording questions through a side signal file outside the trail would introduce a second communication channel alongside the trail. Keeping the trail as the single source of truth lets the host detect a seat's question during an active ACP turn and lets `telar status` and future `SurfacePlugin` adapters project the User's inbox directly from the trail.

## Decision

### 1. The `telar ask` Seat verb

`telar ask <question> [--json]` (or `telar ask --file <path> [--json]`) is a Seat verb.

1. **Seat context.** `telar ask` requires a valid `TELAR_SEAT` seat context pointing to an active seat on an existing trail. Missing `TELAR_SEAT` is refused with `NO_SEAT`; malformed seat addresses refuse with `INVALID_SEAT`; unknown or closed seats refuse with `UNKNOWN_SEAT` or `SEAT_CLOSED`; a foreign `-i`/`--instance` refuses with `SEAT_VIEW_REFUSED`.
2. **Question validation.** Question text comes from the positional `<question>` argument or `--file <path>` (mutually exclusive). Trimmed question text must be non-empty; blank or missing text is refused with `EMPTY_QUESTION` without writing to the trail.
3. **Trail recording.** `telar ask` appends an `extension-observed` fact on the trail at point `input:telar.ask` carrying the seat id, role, active case ids, trimmed question text, and timestamp, with no side signal file. One checked constructor in `telar-core` reads `input:telar.ask`, `input:telar.reply` and `input:telar.reply-read`: it reads only the payload keyed by the input's point, refuses an input that also carries another of these payloads, and requires the provenance to name the payload's seat (`telar.reply:<question>` for a reply). The engine indexes an ask as an open question only when its question text is non-blank and its seat is bound and not closed. It refuses any other input before it is appended, and replay refuses a trail that holds one. The reducer, replay, the compact `telar show` projection and `telar status` all read inputs through that constructor. A question's role comes from its bound seat, not from the payload. On success it prints `ASK_RECORDED <seat> <id>` (or the question JSON object with `--json`).

### 2. Active ACP turn cancellation and `asked` outcome

1. **Host detection and cancellation.** While `session/prompt` is in flight for a runtime seat, the host polls the trail for a new `input:telar.ask` entry from that seat. As soon as one appears, the host sends an ACP JSON-RPC 2.0 notification (`session/cancel` with `sessionId`) once so the agent stops promptly. The host also checks the trail once after `session/prompt` completes so questions written immediately before turn exit are never missed.
2. **Turn outcome and accounting.** The host passes the recorded question (`asked`) into `runtime:outcome` (`acpRuntime.outcome`). Whenever `asked` is non-empty, `acpRuntime.outcome` classifies the turn as `{ kind: "asked", session, question, usage, costUsd }` even when ACP `stopReason` is `"cancelled"`. The recorded `telar ask` on the trail is authoritative: once the host detects and cancels for it, the host records `work-recorded` with `outcome: "asked"`, `profile`, `session`, and any usage and USD cost returned by `runtime:outcome` even if a custom runtime ignores `asked` or returns a non-`asked` outcome, keeping the question in the User's inbox and shutting the agent process down cleanly (`idle`, zero lingering processes).
3. **Wake pausing and resumption.** The host marks the seat's turn record in phase `asked` on the current work digest so subsequent passes over unchanged work do not re-wake the seat. Once the seat's work digest changes, the host resumes normal waking. A pending question never enters the work digest, so an unanswered question alone starts no turn and costs nothing. A later turn of any outcome, a message, a read or a host restart leaves the question open. Only a `telar reply` to that question (§4) or closing the seat resolves it.

### 3. User inbox projection

The User's inbox is projected directly from the trail: every `input:telar.ask` entry of an active seat that no `input:telar.reply` has answered. Each item keeps its original fact id, text, seat, role, cases and time through restart and replay. `telar status --json` exposes each instance's open questions under `instances[].inbox` (omitted when empty so existing `telar.status/2` documents remain unchanged). `telar status` renders each one on an `inbox` line that starts with its fact id, so the User can name it in `telar reply`. Closing a seat drops its open questions and unread replies from the projection and keeps every fact on the trail.

### 4. The `telar reply` Operator verb

`telar [-i <instance>] reply <question> <answer> [--json]` (or `--file <path>` in place of `<answer>`) is an Operator verb. The User runs it.

1. **Context.** It resolves one instance the normal way and refuses a seat context (`TELAR_SEAT`) with `SEAT_VIEW_REFUSED`. It has no seat or role flag: the asking seat comes from the question.
2. **Validation.** The trimmed answer must be non-empty (`EMPTY_REPLY`). `<question>` must be a fact id `f-<digits>` (`INVALID_QUESTION`) of a question that an active seat asked and nobody has answered (`QUESTION_NOT_OPEN`). Fact ids are local to a trail, so with `telar status --all` the User passes `-i` with the instance the line came from. A refusal writes nothing.
3. **One trail input.** Under the trail's write lock, `telar reply` appends one `extension-observed` fact at `input:telar.reply` carrying `askId`, `seat` and `answer`, with provenance `telar.reply:<question>`. Applying that fact resolves exactly that question and creates one unread reply for its seat. Resolution and delivery are one transition, so a crash cannot clear a question without delivering its answer. A retry after lost output finds the question resolved and refuses with `QUESTION_NOT_OPEN`, so it cannot deliver twice. The engine checks the same rules on replay, so a trail with a forged reply does not replay.
4. **Output.** It prints `REPLY_RECORDED <question> <reply>`, or `{id, askId, seat, answer}` with `--json`, after the commit.

### 5. The asking seat receives the answer

1. **Show.** `telar show` lists the seat's unread replies under `replies` in `telar.show/2` (`id`, `askId`, `question`, `answer`; omitted when empty), and the text brief prints each one with `telar read <reply>`. Only the asking seat sees its replies. A replacement seat in the same role never inherits them. Show stays read-only.
2. **Read.** `telar read <reply>` appends one `input:telar.reply-read` fact with `seat` and `replyId` and the seat's provenance. It prints `READ_RECORDED <question> <seat> <reply> (1 entries)`. Any other id goes through the existing message handling, so a question id is never a receipt. A second read, or a read from another seat, refuses without revealing the text and writes nothing.
3. **Waking.** The host adds each unread reply to the seat's work digest and turn prompt as the reply id. A reply therefore breaks the `asked` suppression of a seat that still owes work, and that seat resumes through the existing actionable turn gate. A reply does not count as non-standing work, so a seat that owes only standing debts keeps the standing idle rule after the turn the reply woke. A seat with no other work waits by default. [ADR 0094](0094-reply-wake-and-role-instructions.md) adds an opt-in wake.

### 6. Three lifetimes

A question lives from `telar ask` until its `telar reply` or the seat's close. A reply lives from `telar reply` until the asking seat's `telar read` or its close. An ACP turn lives from its prompt until its outcome. The three are independent: an `asked` turn ends at once while its question stays open, and a reply can arrive while no turn runs.

## Consequences

- Any runtime seat can ask the User a question with one verb (`telar ask`) without runner-specific dialogs or side signal files.
- The trail remains the sole channel between seats, the host, `telar status`, and future `SurfacePlugin` adapters. `telar-core` indexes open questions and unread replies from the reserved `input:telar.ask`, `input:telar.reply` and `input:telar.reply-read` points and checks them identically live and on replay.
- A question no longer disappears when its seat finishes an unrelated turn. Operators answer by the stable id that `telar status` shows instead of polling for short-lived questions.
- A seat whose question was cleared by the old rule shows it again after the upgrade, because the trail never recorded an answer. Engine checkpoints written before this change lack the reply index and fall back to a cold replay once.
- Turns that end via `telar ask` record exact `outcome: "asked"`, profile, session, token usage, and USD cost on the trail and leave zero lingering agent processes.
