# Run scenarios

`telar scenario run <paths...>` runs each scenario's steps against the engine, checks every expectation, replays the run's trail and compares the result. With `--trail <file>` the trail is stored in SQLite instead of memory.

## Sub-features

- `run-pass` prints `PASSED <path> (<id>, <n> steps, replay ok)` and exits 0.
- `run-fail` prints `FAILED <path> (<id>):` and one `steps[<i>] <check>: <message>` line per failed expectation, and exits 1.
- `run-unsupported` prints `UNSUPPORTED <path> (<id>):` with one `<path> [<feature>]: <reason>` line each, and exits 2.
- `run-allow-unsupported` exits 0 for an unsupported scenario when `--allow-unsupported` is given.
- `run-trail` stores the trail in a new SQLite file.
- `run-trail-one` refuses `--trail` with more than one scenario path.
- `run-invalid` reports an invalid scenario as `INVALID` and exits 1.

## How to get to it (user POV)

- Run `telar scenario run <file-or-dir>...`.
- Run `telar scenario run --trail <file.sqlite> <file>`.
- Run `telar scenario run --allow-unsupported <paths>`.

## Driving it with verify.sh

Preconditions: baseline.

- **Pass in memory.** Run `verify.sh run "$RUN" run-mem scenario run t2-gated-check.scenario.json`. Stdout is `PASSED t2-gated-check.scenario.json (t2/check-gated-release, 8 steps, replay ok)` and `exit=0`. `ls "$SCRATCH"` shows no new file.
- **Pass with trail.** Run `verify.sh run "$RUN" run-trail scenario run --trail run.sqlite t2-gated-check.scenario.json`, then `verify.sh trail "$RUN" run.sqlite`. `exit=0` and the dump has 8 facts, the first `case-opened`.
- **Fail.** Run the same command again with the same trail: `verify.sh run "$RUN" run-reuse scenario run --trail run.sqlite t2-gated-check.scenario.json`. Stderr has `FAILED` and `UNIQUE constraint failed: facts.id`, and `exit=1`.
- **Unsupported.** Run `verify.sh run "$RUN" run-unsupported scenario run plugin.scenario.json`. Stderr has `UNSUPPORTED` and `requires --plugin guild`, and `exit=2`.
- **Allow unsupported.** Run `verify.sh run "$RUN" run-allow scenario run --allow-unsupported plugin.scenario.json`. Stderr still has `UNSUPPORTED` and `exit=0`.
- **Trail with two paths.** Run `verify.sh run "$RUN" run-two scenario run --trail two.sqlite t2-gated-check.scenario.json plugin.scenario.json`. Stderr is `error: --trail supports one scenario path at a time` and `exit=1`.
- **Invalid.** Run `verify.sh run "$RUN" run-invalid scenario run invalid.scenario.json`. Stderr has `INVALID` and `exit=1`.

## Gotchas

- `replay ok` in a `PASSED` line covers the runner's own replay. Prove a stored trail with [Replay a trail](./scenario-replay.md) in a separate process.
- A trail file that already holds facts makes the second run fail at its first write. Always use a fresh trail name.
- With several paths the exit code is 1 if any failed, else 2 if any was unsupported, else 0.
- `--allow-unsupported` changes only the exit code. The `UNSUPPORTED` report still prints.
