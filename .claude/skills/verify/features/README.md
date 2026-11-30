# telar CLI verification map

This directory is the maintained source for verifying the user-facing behavior of the `telar` binary. Read this index, then use the matching feature file as the recipe.

## Baseline preconditions

- `S=.claude/skills/verify/scripts/verify.sh`, run from the repo root. Every recipe calls the helper as `$S`.
- `$S build` has built the binary at this checkout's `HEAD`.
- `$S new <label>` printed `doctor: ok` and the `RUN` and `SCRATCH` paths.
- `SCRATCH` holds `t2-gated-check.scenario.json`, `t2-gated-check.spec.json`, the four `t9a-ack-*.scenario.json` with `t9a-ack.spec.json`, `plugin.scenario.json`, `plugin.sh`, `gate.sh`, `ack-owed.json`, `ack-two-misses.json`, `ack-withheld.json`, `invalid.scenario.json`, `apply.spec.json` with `apply-open.json`, `apply-green.json` and `apply-refused.json`, and `explore/` with the six explore fixtures, each a `<name>.scenario.json` with its `<name>.spec.json`.

## Driving conventions

- Run every command as `$S run "$RUN" <name> <telar args...>`. It runs with `SCRATCH` as the working directory. `$S in "$RUN" <dir> <name> <telar args...>` runs in `SCRATCH/<dir>`, for `init` and `test`.
- Give each command a new `<name>`. Evidence files are named after it.
- Use a new trail file name for every `--trail` run. A trail that already has facts makes the next run fail.
- Use absolute `SCRATCH` paths for `--exec` and `--arg`.

## Proof and skip reporting

- CLI proof is the command, stdout, stderr and exit code from `RUN`.
- Trail proof is the `facts` dump from `$S trail` plus a `REPLAY_OK` from a separate `scenario replay` process.
- Plugin proof includes the stub's `calls.log` and `calls.log.launches`.
- Record the feature file and sub-feature ID with every artifact.
- Do not report a sub-feature as verified through a different entry point.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior, then four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with verify.sh`, `Gotchas`.

## Features

- [Version](./version.md): `telar --version`.
- [Check scenarios](./check-scenario.md): `telar check scenario` on files and directories, valid and invalid.
- [Test an installation](./test.md): `telar test` after `telar init`, exit codes 0/1/2, trail proofs, refusals.
- [Replay a trail](./scenario-replay.md): `telar scenario replay` on a stored SQLite trail.
- [Stdio plugins](./stdio-plugins.md): `--plugin/--exec/--arg` hosts that fill namespaced inputs through `scenario explore`, flag refusals, and replay of an `apply` trail without a launch.
- [Apply](./apply.md): `telar apply` on a live trail, `--spec` install, refusals, stdin, and two concurrent writers.
- [Explore from a scenario](./scenario-explore.md): `telar scenario explore`, the `telar.explore.v1` report, stranded cases, exit codes 0/1/2.
- [Message acks](./acks.md): read and answer acks, misses, withheld seats, `draft --message`, and corrupted trails refused on both replay paths.
