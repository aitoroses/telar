# ADR 0079: telar status --surface prints one instance's inbox through a surface plugin

## Status

Accepted. 2026-12-13, telar#544 Part 9 P1. Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md), [ADR 0064](0064-telar-status-prints-text-by-default.md), [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) and [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md).

## Context

[ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md) gave every installation a `SurfacePlugin` port whose `inbox` projects a `telar.status/2` document into inbox items, but nothing called it. An Operator could not see an inbox the way a surface projects it, and a surface author could not check a projection on the real CLI. `terminalSurface` also left out the open questions that [ADR 0072](0072-telar-ask-amends-the-verb-set.md) puts in `instances[].inbox`, so a surface built on it lost the questions the User has to answer.

## Decision

### 1. One flag on `telar status`

`telar [-i <instance>] status --surface <id> [--watch]` is an Operator mode of `telar status`. It adds no verb.

- It resolves exactly one instance by the normal rules and keeps it for the whole command, including every `--watch` redraw. It never falls back to `--all`: with no instance chosen it refuses with `NO_INSTANCE`, whose fix never suggests `--all`; an unregistered or ambiguous configuration directory gets `-i <instance>`, `telar use` and registering the directory with `telar check`.
- It conflicts with `--all`, `--json`, `--since` and `--check`. An empty `<id>` is a usage error.
- Any `TELAR_SEAT` refuses with `STATUS_NEEDS_HOST`, before the cross-instance exceptions of `view: "all"` seats and with `-i`.

### 2. A read-only projection by the installation

Each snapshot builds the instance's `telar.status/2` document the way `telar status --json` does, with no cutoff and no checks. Unlike ordinary status, the inspection requires the trail: a trail missing when it is probed refuses with `NO_TRAIL`, and so does `--watch` when the trail is missing as it starts watching. A document whose instance carries an `error` refuses with `INSTANCE_ERROR`. A broken instance never shows as an empty inbox.

It then loads the locked installation read-only: the same verified module load gives the evaluated configuration and the one installation module. Nothing is downloaded or cached, and an uncached release refuses. `telar.lock` must pin exactly the installation imports of that load, by the rule `telar check` uses, or it refuses with `LOCK_STALE`. A configuration whose `name` is not the instance's refuses with `INSTALLATION_ERROR`. The CLI checks that `install:surfaces` lists `<id>` (else `UNKNOWN_SURFACE`) and that `install:surface-admit` admits the `surfaces` cfg of `telar.config.ts`, or `{}` (else `INVALID_SURFACE`). It then calls `surface:inbox` once with `{ surface, cfg, status }`. The surface gets no seat, no host grants and no other instance's data. A thrown error, a bad frame or a timeout refuses with `INSTALLATION_ERROR`.

`telar status` stays read-only ([ADR 0064](0064-telar-status-prints-text-by-default.md) §5): no lock, no write to the trail or the home.

### 3. The CLI checks every item

The reply must be an array of `SurfaceInboxItem`. The CLI decodes it into typed items before printing anything: `yourTurn`, `stuck` and `held` items with a `roles` array (empty for a stuck gate), and `ask` items with `instance`, a fact `id` (`f-<digits>`), a valid `seat`, a non-empty `roles` list and `question`, an integer `askedAtMs` and optional `cases`. An unknown kind, a wrong type (an explicit `null` in an optional field included), a missing field or an item naming another instance refuses with `INVALID_SURFACE`. The surface chooses and orders the items, so the CLI never rebuilds them from the status document.

### 4. One text frame

The frame is a heading `<instance> inbox · <id>`, then one row per item in the surface's order, or `Inbox empty`. An ask row starts with its fact id, which `telar reply` takes, then the role, `<instance>/<seat>`, the question, the time and any cases. Other rows show the kind, roles, case, state, title, question and held surface that the item carries. Control characters (CR, LF, ESC, DEL, C1) in every field print as visible escapes. So do those in the message, fix and guide of every refusal the mode prints, whatever raised it, and the refusal keeps its code. Only the watch renderer writes terminal control sequences.

`--watch` uses the status watcher on the pinned instance's home and the existing watch loop. It redraws only when the canonical serialization of the typed items changes, so a pass that changes ages, disk samples or the trail sequence but not the items prints nothing. A refresh that fails prints the refusal and exits `1`.

### 5. `SurfaceInboxItem` gains an `ask` variant

`SurfaceInboxItem` becomes a union. The existing `yourTurn`, `stuck` and `held` shape stays as it is. The new variant is `{ kind: "ask", instance, id, seat, roles, question, askedAtMs, cases? }`. `terminalSurface` appends one ask per open question in `instances[].inbox`, in instance and inbox order, after its other rows. It copies the fact id, seat, question, time and cases and keeps an omitted `cases` omitted. [ADR 0072](0072-telar-ask-amends-the-verb-set.md) stays the only rule for which questions are open.

## Consequences

- An Operator sees an installation's inbox, as a declared surface projects it, without a second status reader. Surface authors prove a projection on the real CLI.
- `telar status`, `telar status --json`, `telar.status/2`, `telar status --watch`, bare `telar` and `telar attach` are unchanged.
- Questions reach surfaces with their identity, so two questions with the same text stay two rows until each is answered or its seat closes.
- New refusal code: `INSTANCE_ERROR`.
