---
name: verify
description: Drive the real `telar` CLI binary the way a user does and capture proof. Covers `telar --version`, `apply` on a live trail (with `--spec`, stdin and concurrent writers), `check scenario`, `telar test` on an installation (after `telar init`), `scenario replay`, `scenario explore` (the `telar.explore.v1` report and stranded cases), stdio plugins through `--plugin/--exec/--arg`, and message acks (read, `answer --message`, `draft --message`, ack debts, corrupted-trail replay on both paths). Use to prove a change to telar-cli, telar-scenario, telar-store or the stdio protocol works end to end, not just in unit tests.
---

# Verify telar

The user surface is one short-lived binary, `telar`. There is no server. Each drive builds the binary once, runs it in a scratch directory that only this run owns, and writes the command, stdout, stderr, exit code and trail contents to an evidence directory that cleanup keeps.

All steps go through [`scripts/verify.sh`](scripts/verify.sh). Run it from anywhere inside the checkout. It locates the repo with `git` and the binary at `$CARGO_TARGET_DIR/debug/telar`, or `<repo>/target/debug/telar` when that is unset, so it works from a worktree. The feature recipes are in [`features/README.md`](features/README.md).

## Launch

```sh
S=.claude/skills/verify/scripts/verify.sh
$S build                 # cargo build --locked -p telar-cli, then prints "telar 0.1.0"
$S new <label>           # prints "run dir: ..." and "scratch: ..."
```

`new` runs the doctor, records `HEAD`, creates a fresh scratch directory under `$TMPDIR/telar-verify.XXXXXX` and copies into it the shipped examples `t2-gated-check.*.json` and `t9a-ack*.json`, and the fixtures from [`fixtures/`](fixtures/). Ready means `new` printed `doctor: ok`. When the doctor fails, `new` prints its problems, exits 1 and creates nothing. Keep the two printed paths as `RUN` and `SCRATCH` for the rest of the run.

Two runs never share state. Each `new` makes its own scratch and evidence directory, and trails are written inside the scratch.

## Doctor

```sh
$S doctor
```

Read only. It checks its tools first, so a missing tool is reported before anything uses it. It prints `doctor: ok telar <version> <binary> head <sha>` and exits 0, or names each problem and exits 1:

- `MISSING tool cargo|jq|sqlite3`: install it. The plugin stub needs `jq` and trail evidence needs `sqlite3`.
- `MISSING binary`: run `$S build`.
- `VERSION`: the binary's `--version` differs from `telar-cli`'s `Cargo.toml` version.
- `STALE <file>`: a source file under `crates/`, `Cargo.toml` or `Cargo.lock` is newer than the binary. Rebuild before you trust any result.

## Drive

```sh
$S run "$RUN" <name> <telar args...>
```

`run` executes the built binary with the scratch directory as its working directory, so relative paths name files in `SCRATCH`. It saves `<name>.cmd`, `<name>.stdout`, `<name>.stderr` and `<name>.exit` in `RUN`, prints them, and ends with `exit=<code>`. Use a new `<name>` for every command.

Use absolute `SCRATCH` paths for `--exec` and `--arg` values. Pass plugin flags as their own groups: a path between `--plugin` and `--exec` ends the group.

```sh
$S run "$RUN" check   check scenario t2-gated-check.scenario.json
$S run "$RUN" live    apply --trail live.sqlite --spec apply.spec.json apply-open.json
$S run "$RUN" replay  scenario replay live.sqlite
$S trail "$RUN" live.sqlite
$S installation "$RUN" t t2-gated-check.scenario.json   # SCRATCH/t/installation.mjs
$S in "$RUN" t init   init ./installation.mjs
$S in "$RUN" t test   test
```

The output contract a drive asserts on:

| Command | Success line (stdout, exit 0) | Failure (stderr) |
|---|---|---|
| `--version` | `telar <version>` | none |
| `check scenario <paths>` | `VALID <path>: <id> (<n> steps)` | `INVALID <path>:` then `  <json-path>: <message>`, exit 1 |
| `test` | `PASSED test <i> (<id>, <n> steps, replay ok)` per scenario, `PROVED test <i> (<id>): <proof>`, then `TESTED <name> (<n> scenarios, <p> trail proofs)` | `FAILED test <i>` or `INVALID test <i>` or `REPLAY_MISMATCH`, exit 1. `UNSUPPORTED test <i>`, exit 2. A JSON refusal (`CONFIG_NOT_FOUND`, `NO_TESTS`), exit 1 |
| `apply --trail <t> [--spec <s>] <inputs>` | one JSON line per written entry | `<CODE>: inputs[<i>]: <reason>`, exit 1 |
| `scenario replay <trail>` | `REPLAY_OK <trail>: <c> cases, <e> entries` | `REPLAY_ERROR <trail>: <reason>`, exit 1 |
| `scenario explore <scenario> --depth <n>` | the `telar.explore.v1` JSON report with `"violations": []` | the same report with violations on stdout, exit 1. `error: ...` on stderr for bad usage or a seed that does not pass, exit 2 |
| bad arguments | none | `error: <message>` or `error: usage: ...`, exit 1 |

## Evidence

Evidence lives in `RUN`, which is `<cargo target dir>/verify/<UTC stamp>-<label>/`, normally `target/verify/...` in the checkout. It is git-ignored and survives cleanup. `cargo clean` deletes it.

- Every drive leaves `<name>.cmd`, `.stdout`, `.stderr` and `.exit`. A proof quotes the success or failure line and the exit code from these files, not from memory.
- An `apply` with `--trail` has a side effect: the SQLite trail. Run `$S trail "$RUN" <trail.sqlite>` to copy it into `RUN` and dump its `facts` table to `<trail>.facts.tsv`. Prove the side effect from this dump, then prove the trail is usable with a separate `scenario replay` process.
- A stdio plugin proof includes the plugin's own record. The stub writes each call frame it receives to the file given as its first argument and one line per launch to `<that file>.launches`. Copy both into `RUN` before cleanup.
- `PASSED ... replay ok` from `test` is the runner replaying its own in-memory trail. It does not prove that a stored trail replays. Only a trail written by `apply` and a separate `scenario replay` process prove that.
- `test`, `check scenario` and `scenario explore` write no trail. Confirm it with `ls "$SCRATCH"` before and after when a change touches the store.
- `doctor.txt` and `head` in `RUN` record which binary and commit the evidence is for.

## Cleanup

```sh
$S cleanup "$RUN"
```

It stops any process whose command line contains the scratch path (only plugin children this run started can match), removes the scratch directory, and lists the evidence it kept. It refuses any path that is not a `telar-verify.*` scratch directory. Run it after every run, failed ones too. To drop old evidence, delete `target/verify/<run>` by hand.

## Helpers

- [`scripts/verify.sh`](scripts/verify.sh): `build | doctor | new <label> | run <run-dir> <name> [telar args...] | in <run-dir> <dir> <name> [telar args...] | installation <run-dir> <dir> <scenario.json...> | trail <run-dir> <trail.sqlite> | tamper <run-dir> <trail.sqlite> <copy.sqlite> <sql> | cleanup <run-dir>`. `installation` writes `SCRATCH/<dir>/installation.mjs`, an installation named `fixture` whose `install:test` returns the scenarios with their spec files inlined. `tamper` copies a scratch trail, drops the copy's append-only triggers, applies the SQL, and saves the SQL and a `facts` dump of the copy in `RUN`.
- [`fixtures/gate.sh`](fixtures/gate.sh): the `hook:guild.send` stub the `t9a-ack` spec needs. Invoke it as `--plugin guild --exec "$SCRATCH/gate.sh" --arg "$SCRATCH/<dir>"`. It allows each call, or answers the next line of `<dir>/verdicts` (`allow` or `deny`), and records calls and launches in `<dir>`.
- [`fixtures/ack-owed.json`](fixtures/ack-owed.json), [`fixtures/ack-two-misses.json`](fixtures/ack-two-misses.json), [`fixtures/ack-withheld.json`](fixtures/ack-withheld.json): `apply` inputs for the `t9a-ack` spec. The first closes a case owing an `ask` ack, for `draft --message`. The second misses that ack twice. The third sends a brief the send hook can withhold.
- [`fixtures/plugin.sh`](fixtures/plugin.sh): a stdio plugin that fills `input:guild.config-check`. Invoke it as `--plugin guild --exec "$SCRATCH/plugin.sh" --arg "$SCRATCH/calls.log"`. It answers with `guild.team` from the scenario config's `team`, or sends an error frame `BAD_CFG` when the config has no `team`.
- [`fixtures/plugin.scenario.json`](fixtures/plugin.scenario.json): two steps that each need the `guild` plugin and expect `guild.team` = `alpha`.
- [`fixtures/invalid.scenario.json`](fixtures/invalid.scenario.json): a scenario that `check scenario` refuses.
