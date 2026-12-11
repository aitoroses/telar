# telar CLI verification map

This directory is the maintained source for verifying the user-facing behavior of the `telar` binary. Read this index, then use the matching feature file as the recipe.

## Baseline preconditions

- `S=.claude/skills/verify/scripts/verify.sh`, run from the repo root. Every recipe calls the helper as `$S`.
- `$S build` has built the binary at this checkout's `HEAD`.
- `$S new <label>` printed `doctor: ok` and the `RUN` and `SCRATCH` paths.
- `SCRATCH` holds `t2-gated-check.scenario.json` with its spec, the four `t9a-ack-*.scenario.json` with `t9a-ack.spec.json`, `explore/` with the explore fixtures (each `<name>.scenario.json` with its `<name>.spec.json`), and the files of [`fixtures/`](../fixtures/).

## Driving conventions

- Write one installation per directory with `$S installation "$RUN" <dir> [--fills <fills.js>] <scenario.json...>`, lock it with `$S in "$RUN" <dir> <name> init ./installation.mjs`, and add host settings with `$S configure`.
- Run host verbs as `$S in "$RUN" <dir> <name> <telar args...>` and seat verbs with `VERIFY_SEAT=<installation>/<seat>` in front.
- Give each command a new `<name>`. Evidence files are named after it.

## Proof and skip reporting

- CLI proof is the command, stdout, stderr and exit code from `RUN`.
- Trail proof is the `facts` dump from `$S trail "$RUN" <installation>` plus a `REPLAY_OK` from a separate `replay`.
- Plugin proof is the fill's observable answer: `SEND_DENIED: verify-deny`, a `PASSED` scenario that needs the fill, or `UNSUPPORTED` without it.
- Record the feature file and sub-feature ID with every artifact.
- Do not report a sub-feature as verified through a different entry point.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior, then four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with verify.sh`, `Gotchas`.

## Features

- [Version](./version.md): `telar --version`.
- [Test an installation](./test.md): `telar test` after `telar init`, exit codes 0/1/2, trail proofs, refusals, installation fills.
- [Host and seats](./host.md): `telar host --once` with initial cases, seating and checks, then `show`, `answer` (draft, `--dry-run`, submit) and send-hook denials under `TELAR_SEAT`.
- [Replay](./replay.md): `telar replay` on the home trail, as host and seat, `NO_TRAIL`, and tampered trails.
- [Explore](./explore.md): `telar explore`, the `telar.explore.v1` reports, stranded cases, exit codes 0/1/2.
- [Message acks](./acks.md): read and answer acks, misses, withheld seats, ack drafts by message id.
- [Query cache and host cost](./query.md): `telar query` materialized cache, checkpointed read models, `host_passes` telemetry, and `host-cost` std view.
