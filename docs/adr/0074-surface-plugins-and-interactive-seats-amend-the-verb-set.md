# ADR 0074: Surface plugins and interactive seats amend the verb set

## Status

Accepted. 2026-12-12. Amended 2026-12-13 by [ADR 0079](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md) and [ADR 0087](0087-native-conversation-surface-contract.md). Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md).

## Context

Under [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md), seats execute turns behind `RuntimePlugin` and persist a native `SessionRef` on the trail. Operators need an interactive way to step into any seat's native session from a surface without coupling `telar` to a specific external UI app, while guaranteeing that the host never races an attached human, that closing the session automatically returns control to the host without a manual release verb, and that attached turns and their cost appear on the trail.

## Decision

### 1. Operator verb `telar attach`

- Add one Operator verb to the [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) verb set:

  ```sh
  telar attach <seat> [--now] [--surface <id>]
  ```

- `<seat>` names an active seat (`<seat>` in the resolved instance, or `<instance>/<seat>`).
- Default (waiting) attach records the seat as held on the trail, waits for any in-flight background turn on that seat to finish cleanly, hands the interactive terminal to the seat's native session via the selected surface, and releases the hold automatically when the attached process exits.
- `--now` additionally signals the running ACP turn to send `session/cancel` once so the turn ends immediately, records it on the trail as `work-recorded` with `outcome: "cancelled"`, and hands off to the interactive session.
- `--surface <id>` selects a `SurfacePlugin`. Without it the surface is always `telar.std/surface/terminal/1`, which every installation has even when it declares no surfaces.
- There is no manual `telar release` verb: releasing the hold is always automatic on attached process exit (or on dead-holder recovery).

### 2. The `SurfacePlugin` port and `terminalSurface`

- `SurfacePlugin<Id, C>` defines:
  - `id` (`<namespace>/surface/<name>/<v>`) and `cfg` (`StandardSchema<C>`)
  - `inbox({ cfg, status })` projecting actionable, stuck, and held items from a `telar.status/2` JSON document
  - `attach({ cfg, seat, session, workspace, resumeCmd })` returning a declarative `SurfaceAttachSpec` (`{ mode: "inherited-tty", command }`)
  - optional `notify({ cfg, seat, text })`
- `telar/std` ships `terminalSurface` (`telar.std/surface/terminal/1`) as the default terminal surface.
- `defineInstallation` accepts `surfaces: [...]` and always adds `terminalSurface`, exposing `install:surfaces`, `install:surface-admit`, `surface:inbox`, and `surface:attach` in every installation.
- The default lives in the port and only there: a `surface:*` call with no `surface` argument resolves to `terminalSurface`, so `telar attach` passes `--surface` through without a default of its own ([ADR 0040](0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md)).
- `telar.config.ts` accepts optional `surfaces: { [<surfaceId>]: cfg }`, validated by `telar check` (`UNKNOWN_SURFACE`, `INVALID_SURFACE`).

### 3. `RuntimePlugin` interactive attach hooks

- `RuntimePlugin` adds two optional hooks wired as `runtime:resume-cmd` and `runtime:since`:
  - `resumeCmd(profile, session, workspace)` returns `{ executable, args?, env?, cwd? }` to attach interactively to `session`. `acpRuntime` parametrizes this via opaque `cfg.resumeCmd` substituting `{session}` with zero tool names in core or runtime code.
  - `since(profile, session, workspace, afterMs, transcript?)` summarizes post-attach work (`{ usage?, costUsd?, text? }`) from native transcript entries at or after `afterMs`, priced through the same pricing table as background turns. The host reads the optional native transcript file resolved by `runtime:transcript-path` and passes its contents to `runtime:since` so runtime plugins remain pure in QuickJS.

### 4. Held state, ownership and release

- **The trail is the sole source of truth for the held state.** Holding a seat writes a `seat-bound` fact setting the reserved trail holder key `held` to the surface id; releasing removes `held`. Neither `Runner` reports nor `SPILL_ORDER` may overwrite or spill `held`.
- **One write takes the hold.** `telar attach` checks the hold, writes the hold file and records `held` inside one trail write transaction. A second attach waits on the trail's write lock and then refuses with `SEAT_HELD`. Only the attach whose PID the hold file names clears `held` and the file on exit.
- **The host marks the seat before it prepares a turn.** Before each profile attempt, the host checks the hold and marks `seats/<seat>.json` `Working` inside one trail write transaction. A held seat is left `Idle` and gets no turn. After taking the hold, `telar attach` waits for the host's ready mark. In each pass, once the seat has no turn in flight and no stuck notice is waiting to be delivered, the host writes `holds/<seat>.ready` with the holder's PID. That write comes after the turn's collection has saved the seat state, the turn record, any failure and any cooldown. With no host running, attach does not wait; it re-probes the host lock, so a host that stops cannot strand it. Either way it then needs the host's own exit proof (no unresolved launch and no live ACP process group), or it refuses with `ATTACH_BLOCKED`. So either the host turn runs and settles and the attach waits for it, or the attach holds and the host skips the seat.
- A local file at `$XDG_STATE_HOME/telar/<instance>/holds/<seat>.json` (`{ pid, force, requestedAtMs, attachedAtMs?, childPid? }`), written only by `telar attach`, serves two purposes only: signalling `--now` (`force: true`) to an active ACP turn and proving whether the holder is alive. The host never rewrites it. It writes its ready mark to the separate `holds/<seat>.ready`, so neither writer can lose the other's fields. A hold file without `held` on the trail never holds a seat.
- **The hold lasts until the native process has exited.** The holder is alive while the `telar attach` PID is alive or while the native process PID (`childPid`) is alive. The native command cannot run before its PID is saved: `attach_to_inherited` starts it behind a gate, a `/bin/sh` that inherits one end of a new socket pair for each launch as an extra descriptor, alongside the attach process's own stdin, stdout and stderr. The gate blocks reading that socket until `telar attach` has written `childPid` (inside a trail write transaction, so dead-holder cleanup never sees a half-published launch). It then closes the socket and `exec`s the command, keeping the PID. The shell keeps a close-on-exec copy of the socket, so a successful `exec` closes it with nothing written. If the `exec` fails (a missing or non-executable command, or a missing interpreter), the shell writes a byte to it on exit. `telar attach` then fails with `ATTACH_FAILED` and records no work. A started command's exit status, even 127, never counts as a failed launch. Only `telar attach` holds the other end. If it dies before releasing the gate, the socket reaches end of file and the gate exits without starting the native session. No path is shared between launches. Otherwise the holder is dead, and so is a `held` with no hold file. The next host pass or attach clears a dead holder's `held` and file inside its write transaction.
- While a seat is held by a live holder, `telar host` starts no background turn for it, a second `telar attach` refuses with `SEAT_HELD`, and `telar status` lists it (`instances[].heldSeats` in `telar.status/2`, with no seat or thread ids).
- `telar attach` runs the resolved command through `ProcessPower::attach_to_inherited` with inherited stdin, stdout and stderr, `TELAR_SEAT=<instance>/<seat>`, and the seat's workspace as `cwd` (the same `work` directory a background turn uses). While it runs, `telar attach` catches `SIGINT` and `SIGQUIT`, so Ctrl-C typed in the attached session reaches the native tool and never kills `telar attach` before it records the turn.
- On process exit, `telar attach` invokes `runtime:since`, commits a `work-recorded` fact (`outcome: "done"`, `profile`, `session`, `evidence`, `cases`), clears any stale turn record, and releases `held`, so later host turns continue on the same `SessionRef`.

### 5. The `cancelled` work outcome

- `work-recorded` `outcome` gains `cancelled`. Like `asked`, the host decides it: when it sent `session/cancel` for a `--now` attach, the turn is `cancelled` whatever the runtime returns, and `runtime:outcome` receives `cancelled: true` to price it. A `cancelled` turn is not a failure: it adds no backoff and no stuck notice.

## Consequences

- Operators attach directly from the terminal to any runtime-backed seat, waiting for an active turn or interrupting it cleanly with `--now`, and every attached turn's cost lands in the trail alongside background turns.
- `telar-core` remains tool-free. `telar.trail/1` gains the `cancelled` work outcome; trails without it replay unchanged.
- Future live-mode seats (Part 8) and external UI surfaces such as `bb` (Part 9) reuse the same `SurfacePlugin` port, trail hold state, and auto-release lifecycle.

## Amended

2026-12-13, [ADR 0086](0086-attach-opens-the-existing-conversation-in-the-chosen-interface.md) limits the inherited terminal and process-lifetime hold to terminal handoff. Native chat surfaces must open the existing conversation and let the host work while the thread stays open.

2026-12-13, [ADR 0079](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md): `SurfaceInboxItem` gains an `ask` variant and `terminalSurface` lists every open question after its other rows. `telar status --surface <id> [--watch]` calls `surface:inbox` for one instance.

2026-12-13, [ADR 0085](0085-a-claude-attach-prices-the-held-sessions-own-transcript-interval.md): for a resume command marked with `transcriptRootEnv`, `telar attach` snapshots the transcript before launch and stamps `throughMs` at exit, and `since` takes an optional `{ cwd, throughMs, priorLines }` so the attach prices only its own interval.

2026-12-13, [ADR 0087](0087-native-conversation-surface-contract.md): a surface declares `mode: "conversation"` with `conversation: 1`, or stays `inherited-tty`. A conversation surface's `attach` gets `{ cfg, seat, binding }` and returns a focus intent, never a command. `--now` stays a terminal act.
