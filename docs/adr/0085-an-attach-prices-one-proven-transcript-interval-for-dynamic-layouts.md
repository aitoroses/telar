# ADR 0085: An attach prices one proven transcript interval for dynamic layouts

## Status

Accepted. 2026-12-13, outcome c-000668 for telar#544 (design f-026597, accepted by the lead in f-026614). Amends [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) (`transcriptPath`, `acpRuntime` cfg) and [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md) §4 (`since` and the attach exit).

## Context

`transcriptPath(profile, session, workspace)` returns one literal path, and `acpRuntime` builds it as `<transcriptDir>/<session>.jsonl`. Neither native CLI keeps its transcripts that way:

- Claude keeps `<CLAUDE_CONFIG_DIR>/projects/<encoded cwd>/<session>.jsonl`. The directory depends on the session's working directory, and a seat resumed in a per-seat worktree runs in a directory the host does not compute: the surface command's `cwd` from `resumeCmd`.
- Codex keeps `<CODEX_HOME>/sessions/YYYY/MM/DD/rollout-<timestamp>-<session>.jsonl`, dated by the session's creation, which may be days before the attach.

So `telar attach` records an unpriced work row on both layouts, as the builder attach on c-000665 showed. The transcript also holds every earlier turn of the session, and Codex reports cumulative counters, so "rows at or after `afterMs`" is not enough to price only the attached interval.

## Decision

1. **`transcriptPath` may return a selector.** It gains an optional fourth argument `{ cwd }`, the physical working directory the native command runs in, and may return a `TranscriptSelector` besides a string or `undefined`:
   - `{ kind: "exact", root, rootEnv, relative }`: the file `root/relative`.
   - `{ kind: "dated", root, rootEnv, dir, prefix, suffix }`: the one file `root/dir/YYYY/MM/DD/<prefix><YYYY-MM-DDTHH-MM-SS><suffix>` across every numeric date directory.

   `runtime:transcript-path` returns `{ path }` for a string, as before, and `{ selector }` for a selector. A string keeps today's read at exit and today's errors.
2. **Only the host reads, and only where the profile points.** For a selector the host refuses to price unless `root` is absolute and equals the value of `rootEnv` in both the profile's `cfg.env` and the final surface command's `env`. Each path component must be a plain name: no `..`, no separator, no symlink, no glob. The host lists only numeric `YYYY`, `MM` and `DD` directories and matches whole file names. It never takes a prefix match, the newest file or another account's root. The command environment never reaches a hook.
3. **The host resolves the command before the boundary.** After authorization and session choice, `telar attach` asks `runtime:resume-cmd` and `surface:attach` once, takes the command's `cwd` (else the seat workspace), resolves it to a physical path, and uses that one directory both to launch and to look up. Hooks that took `workspace` keep the seat workspace.
4. **A boundary under the hold proves the interval.** Before launch, the host resolves the selector and records the file's relative path, identity and complete-line prefix. Proven absence is a boundary too. A pre-launch file that does not end in a newline, two candidates, or a read error is no boundary. At exit it resolves again and requires the same file whose bytes still start with the prefix, or, after proven absence, one new file. Anything else (replaced, truncated, ambiguous, unreadable) prices nothing: `runtime:since` gets no transcript, and the attach still records its one work row without readings. Only the boundary's I/O runs under the hold; no trail transaction spans it or the native process.
5. **`since` takes the interval.** It gains an optional sixth argument `{ cwd, throughMs, priorLines }`. The host passes the verified file once, with `priorLines` the count of complete lines before launch. A runtime uses the prior lines only for identity, duplicate IDs and counter baselines, and prices new rows stamped in `[afterMs, throughMs]`. The five-argument call stays valid.
6. **`acpRuntime` gains `transcriptLayout`.** `"claude-project"` selects `exact` under `CLAUDE_CONFIG_DIR` and `"codex-rollout"` selects `dated` under `CODEX_HOME`. Admission requires the matching absolute `env` entry and refuses `transcriptLayout` beside `transcriptDir`. With a layout and no context, `transcriptPath` and `since` return `undefined`.
   - **Claude:** the directory is the cwd with every character outside `[A-Za-z0-9]` replaced by `-`. Past 200 characters it is the first 200, `-`, and the base-36 absolute value of the signed 32-bit `h * 31 + c` hash of the cwd, as the Claude SDK writes it. Only `assistant` rows count. Each `message.usage` needs numeric `input_tokens` and `output_tokens` and counts once per message ID (UUID fallback), taking its last streamed line. An ID seen before the boundary never counts. A new row whose `sessionId` or `cwd` differs, or a usage without those counters, prices nothing. The model is `message.model`; an ID whose lines name different models keeps its tokens with no model.
   - **Codex:** `session_meta` must carry `id` equal to the session and `cwd` equal to the context cwd, and so must the `cwd` of each new `turn_context`. Each `turn_context` sets the model to its own `model`, else `cfg.model`, else none. Every `total_token_usage` and `last_token_usage` must carry the five numeric counters `input_tokens`, `cached_input_tokens`, `cache_write_input_tokens`, `output_tokens` and `reasoning_output_tokens`. The last total before the boundary is the baseline. Each new total that changes counts its advance once, and an identical total counts nothing. An advance with a decrease, with more cached than input tokens, or that disagrees with a present `last_token_usage` prices nothing. Without a baseline the first new total counts its `last_token_usage` only when that fits within the total and equals it or follows a new `turn_context`. Input is `input_tokens - cached_input_tokens`, cache reads are `cached_input_tokens`, cache writes are `cache_write_input_tokens`, output is `output_tokens`, and `reasoning_output_tokens` is `thought`, never added to output.

7. **USD only when every counted row is proven.** An interval keeps every token it counted, but reports `costUsd` only when every counted row has a model with a `cfg.pricing` entry that rates each kind of token it carries (input, output, cache reads, cache writes, 1-hour cache writes). An explicit zero rate counts as a rate. Background turns and `transcriptDir` keep their pricing.

No verb, flag, grant, persistent state or trail format changes.

## Consequences

- An attach on a per-seat worktree or a dated Codex session records one priced row for its own interval, and a background turn's tokens are never charged twice.
- Missing or doubtful evidence stays visible as an unpriced row; telar never guesses a price.
- Switching a profile to a layout sets `CLAUDE_CONFIG_DIR` or `CODEX_HOME` in its `env`, which also reaches its background turns, so a rollout proves one priced background turn per changed profile before relying on an attach.
- Profiles with a fixed `transcriptDir` behave as before.
