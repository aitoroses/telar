# Test an installation

`telar test` runs the scenarios an installation returns from `install:test`, each against the engine with its expectations and an in-memory replay, then checks each scenario's trail proofs (SQL with expected rows). It reads `telar.config.ts` and `telar.lock` in the working directory, so `telar init <installation>` comes first. It takes no arguments and writes no file.

## Sub-features

- `test-pass` prints `PASSED test <i> (<id>, <n> steps, replay ok)` per scenario, then `TESTED <name> (<n> scenarios, <p> trail proofs)`, and exits 0.
- `test-proof` prints `PROVED test <i> (<id>): <proof>` for each proof whose rows match.
- `test-fail` prints `FAILED test <i> (<id>):` with one `steps[<i>] <check>: <message>` line per failed expectation, then `FAILED <name> (...)`, and exits 1.
- `test-invalid` reports a scenario the loader refuses as `INVALID test <i>:` and exits 1.
- `test-unsupported` prints `UNSUPPORTED test <i> (<id>):` with one `<path> [<feature>]: <reason>` line each, and exits 2 when nothing failed.
- `test-refusals` refuses with a JSON `{code, fix, message}` on stderr and exit 1: `CONFIG_NOT_FOUND` without `telar.config.ts`, `NO_TESTS` when `install:test` returns `[]`, `INSTALLATION_HASH_MISMATCH` when the installation changed after `telar init`.

## How to get to it (user POV)

- Write an installation, run `telar init ./installation.mjs`, then `telar test`.

## Driving it with verify.sh

Preconditions: baseline. `$S installation "$RUN" <dir> <scenario.json...>` writes `SCRATCH/<dir>/installation.mjs`, an installation named `fixture` whose `install:test` returns the scenarios with their spec files inlined, and copies it into `RUN`. `$S in "$RUN" <dir> <name> <telar args...>` is `run` with `SCRATCH/<dir>` as the working directory. Use one `<dir>` per installation, since `init` locks it.

- **No configuration.** `$S run "$RUN" test-noconfig test`: stderr `{"code":"CONFIG_NOT_FOUND","fix":"run telar init <installation>","message":"telar.config.ts is missing"}`, `exit=1`.
- **Pass.** `$S installation "$RUN" pass t2-gated-check.scenario.json`, `$S in "$RUN" pass test-init init ./installation.mjs` (`INITIALIZED telar.config.ts`), then `$S in "$RUN" pass test-pass test`: stdout `PASSED test 0 (t2/check-gated-release, 8 steps, replay ok)` and `TESTED fixture (1 scenarios, 0 trail proofs)`, `exit=0`.
- **Fail.** `jq '.id = "verify/t2-wrong-state" | .steps[2].expect.states["$r1"] = "verified"' "$SCRATCH/t2-gated-check.scenario.json" > "$SCRATCH/t2-wrong.scenario.json"`, then `$S installation "$RUN" fail t2-gated-check.scenario.json t2-wrong.scenario.json`, `init` in `fail`, and `$S in "$RUN" fail test-fail test`: stdout `PASSED test 0 (...)` and `FAILED fixture (2 scenarios, 0 trail proofs)`, stderr `FAILED test 1 (verify/t2-wrong-state):` and `  steps[2] states.$r1: expected state verified, got boarded`, `exit=1`.
- **Invalid.** The same with `"nowhere"` instead of `"verified"`: stderr `INVALID test 1:` and `  steps[2].expect.states.$r1: unknown state nowhere for protocol release`, `exit=1`.
- **Unsupported.** `$S installation "$RUN" unsupported plugin.scenario.json`, `init`, then `test`: stderr `UNSUPPORTED test 0 (verify/plugin-config-check):` with `requires the guild plugin` lines, `exit=2`.
- **Fill.** `$S installation "$RUN" fill --fills config.fills.js plugin.scenario.json`, `init`, then `test`: stdout `PASSED test 0 (verify/plugin-config-check, 2 steps, replay ok)` and `TESTED guild (1 scenarios, 0 trail proofs)`, `exit=0`. The installation answers `input:guild.config-check` itself.
- **Proof.** After `$S installation "$RUN" proof t2-gated-check.scenario.json`, add a proof to its first test: `sed -i '' 's|^const tests = \[{"scenario"|const tests = [{"proofs":[{"name":"opened","sql":"SELECT kind FROM facts WHERE seq = 1","rows":[{"kind":"case-opened"}]}],"scenario"|' "$SCRATCH/proof/installation.mjs"`. Then `init` and `test`: stdout `PROVED test 0 (t2/check-gated-release): opened` and `TESTED fixture (1 scenarios, 1 trail proofs)`, `exit=0`.
- **No tests.** An installation whose `install:test` answers `[]`: `test` prints `{"code":"NO_TESTS",...,"message":"installation fixture returned no scenarios from install:test"}`, `exit=1`.
- **Changed after init.** Rewrite `installation.mjs` in a directory already initialized, then `test`: `INSTALLATION_HASH_MISMATCH`, `exit=1`. `$S in "$RUN" <dir> relock check` prints `CHECKED fixture (...)` and the next `test` runs the new scenarios.
- **Bad arguments.** `$S run "$RUN" test-args test extra`: `error: usage: telar test`, `exit=1`.

## Gotchas

- The installation runs in QuickJS, so the scenario JSON passes through JavaScript: `2.0` arrives as `2`, and a number below the smallest double becomes `0`. Exact-number behavior is covered by the Rust tests through `telar_scenario::fixture`, not by the CLI.
- The only plugin is the installation itself, under its name. A scenario that needs a `guild` fill passes only under an installation built with `--fills` that declares `NAME = "guild"`.
- `replay ok` is the runner replaying its own in-memory trail. `test` stores no trail. Prove a stored trail with [Host and seats](./host.md) and [Replay](./replay.md).
- With several scenarios the exit code is 1 if any failed, else 2 if any was unsupported, else 0.
