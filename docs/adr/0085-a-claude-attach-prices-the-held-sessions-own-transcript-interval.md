# ADR 0085: A Claude attach prices the held session's own transcript interval

## Status

Accepted. 2026-12-13, outcome c-000687 for telar#544 (design f-027203, accepted by the lead in f-027220). Amends [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) (`transcriptPath`, `resumeCmd` and the `acpRuntime` cfg) and [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md) §4 (`since` and the attach exit).

## Context

`telar attach` prices the native session through `runtime:transcript-path` and `runtime:since`, and `acpRuntime` finds the transcript only as `<transcriptDir>/<session>.jsonl`. Claude keeps a session at `<CLAUDE_CONFIG_DIR>/projects/<encoded cwd>/<session>.jsonl`, where the cwd is the directory the native client runs in. Guild resumes each builder seat in its own worktree, so one fixed directory cannot hold every seat's file, and the builder attach on c-000665 recorded no readings.

The same file also holds every earlier background turn of the session. Rows stamped after `afterMs` include replays, and the rejected combined change (#679, head 8e688f13) charged a replayed message again when it reached the interval under a UUID alias. This ADR covers Claude only. Codex dated discovery stays out.

## Decision

1. **The layout is opt-in on the ACP profile.** `AcpRuntimeCfg` gains `transcriptLayout: "claude-project"`. Admission refuses it beside `transcriptDir` and requires an absolute `env.CLAUDE_CONFIG_DIR`, even for the default account. Profiles without it behave as before.
2. **The resume command carries the marker.** With the layout, `acpRuntime.resumeCmd` adds `transcriptRootEnv: "CLAUDE_CONFIG_DIR"` to its `RuntimeResumeCommand`. A wrapper that delegates `resumeCmd` keeps it. `telar attach` removes the marker before `surface:attach`. Only a marked command asks for the transcript before launch. An unmarked command keeps the post-exit three-argument `transcriptPath` and five-argument `since` calls, their timing and their errors.
3. **The hooks take the launch context.** `transcriptPath` takes an optional fourth argument `{ cwd }` and still returns a string or `undefined`. `since` takes an optional sixth argument `{ cwd, throughMs, priorLines }`. `defineRuntime` passes each only when the host sends `context`, and it refuses a relative `cwd`, a `throughMs` below `afterMs` or a `priorLines` that is not a non-negative integer (`INVALID_INPUT`). Hooks that took `workspace` keep the seat workspace.
4. **One path, derived and never searched.** For a marked command the host takes the final inherited-tty command's cwd (else the seat workspace) and resolves it once to a physical directory through a files grant. It launches the client there and passes the same directory as `cwd`. `acpRuntime` returns `<root>/projects/<encoded cwd>/<session>.jsonl`. The encoding replaces every UTF-16 unit outside `[A-Za-z0-9]` with `-`, keeping repeats. Past 200 units it is the first 200, `-` and the base-36 absolute value of the signed 32-bit hash of the original cwd (start at 0, multiply by 31 and add each unit). The session must match `^[A-Za-z0-9][A-Za-z0-9._-]*$`, else there is no path. The host prices only when the profile's `env.CLAUDE_CONFIG_DIR`, the resume command's and the final command's are the same absolute root and the path lies under it by components. It never lists a directory, takes a prefix match or reads another root.
5. **A snapshot under the hold bounds the interval.** Before launch the host reads the file through a files grant scoped to the root, which refuses traversal and symlinks, and checks the file's identity around the read. Proven absence is a boundary. A present file is one only when it is a stable regular UTF-8 file whose bytes are empty or end in LF. The host stamps `throughMs` when the client exits, before it waits again. It then reads the file once more and accepts a new file only after proven absence, else the same identity starting with the exact snapshot bytes. It passes the complete text with `priorLines`, the snapshot's line count, and the inclusive `[afterMs, throughMs]`. Any other outcome, a hook error included, leaves the attach's one work row without readings. Launch, release, cancellation and continuation are unchanged. No trail transaction spans the file reads or the client.
6. **Every record is decoded before anything is counted.** The interval reads nothing when any of these holds:
   - A record, history included, is not a JSON object on its own line. The text splits on LF, a CR before the LF is dropped, and only the empty split after a final LF is ignored, so a blank or whitespace line fails.
   - A record supplies a `sessionId` other than the session or a `cwd` other than the context cwd.
   - An `assistant` record has no `message` object, has no `timestamp` that `parseIsoUtc` places, or has a non-string `message.id`, `uuid` or `message.model`, or a blank `message.model`.
   - An `assistant` record has neither a non-blank `message.id` nor a non-blank `uuid`.
   - One `uuid` sits beside two different `message.id`s, or two records of one resolved identity name different models.
   - A supplied `message.usage` is not an object, or its `input_tokens` and `output_tokens` are not non-negative safe integers.
   - A supplied `cache_read_input_tokens`, `cache_creation_input_tokens`, `cache_creation.ephemeral_5m_input_tokens`, `cache_creation.ephemeral_1h_input_tokens` or `output_tokens_details.thinking_tokens` is not a non-negative safe integer, or a supplied `cache_creation` or `output_tokens_details` is not an object. `null` is supplied, and only omission takes the default.
   - The TTL counts sum above the stated writes, thinking exceeds output, or a total is unsafe.

   Omitted writes are the TTL sum. A record without `usage` still carries its identity.
7. **Identities resolve across the whole file before counting.** `message.id` is the primary identity. Each `uuid` seen beside a primary maps to it, so a UUID-only record resolves to its primary wherever that appears, and an unmapped UUID is its own identity. An identity seen in the first `priorLines` records or stamped before `afterMs`, under any alias, never counts. Every other identity counts its last usage stamped in `[afterMs, throughMs]` once, so streamed blocks and exact repeats count once. Its model is the one its records name, never the profile's or another row's.
8. **Prices come from the existing rate table.** A message's rate is `pricing[model]`, else `pricing` for the model name before `[`. `costUsd` is reported only when every message with a non-zero charged category has a model and a rate for that category: `input`, `output`, `cacheRead`, `cacheWrite` for 5-minute writes, and `cacheWrite1h` for 1-hour writes. Thinking stays inside output. An explicit zero rate is valid. Verified tokens without such rates give tokens and no USD. No verified usage gives no readings, and `parseSince` keeps the legacy reader for other profiles.

No verb, flag, grant, persistent state or trail format changes.

## Consequences

- A Claude builder attach records exactly one work row whose readings are its own interval, for both the waiting and the `--now` attach, wherever the seat's worktree is and whichever account the profile names.
- Missing, replaced, truncated, unprovable or invalid evidence, and a root that differs between the profile and the command, leave the row without readings. Telar never guesses a path, tokens or a price.
- Setting `env.CLAUDE_CONFIG_DIR` on a profile also reaches its background turns, so a rollout shows one priced background turn per changed profile before relying on an attach.
- A `CLAUDE_CONFIG_DIR` that is itself a symlink is refused by the files grant, so the attach records no readings.
- Profiles with a fixed `transcriptDir`, custom runtimes and other providers keep their behavior.
