---
name: verify
description: Drive the real `telar` CLI binary the way a user does and capture proof. Covers `telar --version`, `telar test` on an installation (after `telar init`), `telar host --once` with initial cases, seating and checks, the seat verbs `show`, `read` and `answer` under `TELAR_SEAT` (draft, `--dry-run`, submit, send-hook denials), `telar replay` on the home trail (and tampered trails), `telar explore` (the `telar.explore.v1` report and stranded cases), installation plugins (input, check and send-hook fills), and message acks. Use to prove a change to telar-cli, telar-scenario, telar-store or the plugin protocol works end to end, not just in unit tests.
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

`new` runs the doctor, records `HEAD`, creates a fresh scratch directory under `$TMPDIR/telar-verify.XXXXXX` and copies into it the shipped examples `t2-gated-check.*.json` and `t9a-ack*.json`, the explore fixtures under `explore/`, and the fixtures from [`fixtures/`](fixtures/). Ready means `new` printed `doctor: ok`. When the doctor fails, `new` prints its problems, exits 1 and creates nothing. Keep the two printed paths as `RUN` and `SCRATCH` for the rest of the run.

Two runs never share state. Each `new` makes its own scratch and evidence directory, and trails are written inside the scratch.

## Doctor

```sh
$S doctor
```

Read only. It checks its tools first, so a missing tool is reported before anything uses it. It prints `doctor: ok telar <version> <binary> head <sha>` and exits 0, or names each problem and exits 1:

- `MISSING tool cargo|jq`: install it. The plugin stub needs `jq`; `trail` and `tamper` also check for `sqlite3` when invoked.
- `MISSING binary`: run `$S build`.
- `VERSION`: the binary's `--version` differs from `telar-cli`'s `Cargo.toml` version.
- `STALE <file>`: a source file under `crates/`, `Cargo.toml` or `Cargo.lock` is newer than the binary. Rebuild before you trust any result.

## Drive

```sh
$S run "$RUN" <name> <telar args...>
$S in "$RUN" <dir> <name> <telar args...>
```

`run` executes the built binary in `SCRATCH`, and `in` in `SCRATCH/<dir>`, an installation's configuration directory. Both set `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME` under `SCRATCH`, so the installation's home (and its trail at `SCRATCH/xdg-data/telar/<installation>/trail.sqlite`) belongs to this run. With `VERIFY_SEAT=<installation>/<seat>`, `in` runs the verb as that seat (`TELAR_SEAT`). Each saves `<name>.cmd`, `<name>.stdout`, `<name>.stderr` and `<name>.exit` in `RUN`, prints them, and ends with `exit=<code>`. Use a new `<name>` for every command.

An installation drive has three setup steps: write the installation, lock it, then add host settings when the host runs.

```sh
$S installation "$RUN" h host.scenario.json         # SCRATCH/h/installation.mjs, named fixture
$S in "$RUN" h init  init ./installation.mjs
$S configure "$RUN" h host.settings.js              # initialCases, seating, checks
$S in "$RUN" h host  host --once
VERIFY_SEAT=fixture/s-000001 $S in "$RUN" h seat show
$S in "$RUN" h replay replay
$S trail "$RUN" fixture
```

The output contract a drive asserts on:

A refusal is `error: <message> (<CODE>)` on stdout, then `  try: <fix>` when it has one; with `--json` it is `{"error":{code,message,fix}}`.

| Command | Success (stdout, exit 0) | Failure |
|---|---|---|
| `--version` | `telar <version>` | none |
| `test` | `PASSED test <i> (<id>, <n> steps, replay ok)` per scenario, `PROVED test <i> (<id>): <proof>`, then `TESTED <name> (<n> scenarios, <p> trail proofs)` | `FAILED test <i>`, `INVALID test <i>` or `REPLAY_MISMATCH` on stderr, exit 1. `UNSUPPORTED test <i>`, exit 2. A refusal, exit 1 |
| `host --once` | the host view, one `telar.show/1` document | a refusal, exit 1 |
| `show` | the seat view under `TELAR_SEAT`, else the host view | a refusal, exit 1 |
| `read <message>` | `READ_RECORDED <case> <seat> <message> (<n> entries)` | a refusal, exit 1 |
| `answer <case\|message>` | the `telar.draft/1` draft | a refusal (`SEND_DENIED`, `DEBT_NOT_OPEN`), exit 1 |
| `answer <target> <file> --dry-run` | `{"ok":true,"fields":[]}` | field problems JSON on stdout, or a refusal, exit 1 |
| `answer <target> <file>` | `ANSWER_RECORDED <case> <seat> (<n> entries)` | as `--dry-run` |
| `replay` | `REPLAY_OK <installation> (<trail>): <c> cases, <e> entries` | a `NO_TRAIL` or `REPLAY_FAILED` refusal, exit 1 |
| `explore --depth <n>` | one `telar.explore.v1` report per scenario per line, `"violations": []` | the same reports with violations, exit 1. Bad usage or a seed that does not pass, exit 2 |
| bad arguments | none | `error: <message>` and the verb's `Usage:` line on stdout, exit 2 |

## Evidence

Evidence lives in `RUN`, which is `<cargo target dir>/verify/<UTC stamp>-<label>/`, normally `target/verify/...` in the checkout. It is git-ignored and survives cleanup. `cargo clean` deletes it.

- Every drive leaves `<name>.cmd`, `.stdout`, `.stderr` and `.exit`. A proof quotes the success or failure line and the exit code from these files, not from memory.
- `host`, `read` and a submitting `answer` write to the installation's trail. Run `$S trail "$RUN" <installation>` to copy it into `RUN` and dump its `facts` table to `<installation>.facts.tsv`. Prove the side effect from this dump, then prove the trail is usable with a separate `replay`.
- A plugin proof names the installation's fill and quotes its answer: a `SEND_DENIED: <reason>` line, a `PASSED` scenario that needed the fill, or `UNSUPPORTED ... requires the <ns> plugin` without it.
- `PASSED ... replay ok` from `test` is the runner replaying its own in-memory trail. Only a home trail and a separate `replay` prove a stored trail replays.
- `test` and `explore` write no trail. Confirm it with `ls "$SCRATCH/xdg-data"` before and after when a change touches the store.
- `doctor.txt` and `head` in `RUN` record which binary and commit the evidence is for.

## Cleanup

```sh
$S cleanup "$RUN"
```

It stops any process whose command line contains the scratch path (only plugin children this run started can match), removes the scratch directory, and lists the evidence it kept. It refuses any path that is not a `telar-verify.*` scratch directory. Run it after every run, failed ones too. To drop old evidence, delete `target/verify/<run>` by hand.

## Helpers

- [`scripts/verify.sh`](scripts/verify.sh): `build | doctor | new <label> | run <run-dir> <name> [telar args...] | in <run-dir> <dir> <name> [telar args...] | installation <run-dir> <dir> [--fills <fills.js>] <scenario.json...> | configure <run-dir> <dir> <settings.js> | trail <run-dir> <installation> | tamper <run-dir> <installation> <name> [sql] | cleanup <run-dir>`.
  - `installation` writes `SCRATCH/<dir>/installation.mjs`, whose `install:spec` is the first scenario's spec and whose `install:test` returns the scenarios with their spec files inlined. It is named `fixture`, or, with `--fills`, the `NAME` the fills file declares, answering its `FILLS` points with its `fill(frame)`. It also fills `runner:wake`, `runner:poll` and `runner:end` with a stub runner, `<name>/runner/stub/1`, which reports each seat `idle` and starts no agent.
  - `configure` merges a settings file (`@SCRATCH@` becomes the scratch path) into `telar.config.ts` after `init`.
  - `tamper` keeps a clean copy of the installation's trail on its first call, restores it, drops the append-only triggers and applies the SQL. Without SQL it only restores the clean copy. The clean copy is taken at the first `tamper`, so take it after the trail holds what you want to corrupt.
- [`fixtures/gate.fills.js`](fixtures/gate.fills.js): the `guild` installation's `hook:guild.send`. It denies any frame that mentions `secret` with `verify-deny`.
- [`fixtures/config.fills.js`](fixtures/config.fills.js): the `guild` installation's `input:guild.config-check`. It answers `guild.team` from the scenario config's `team`, or fails with `BAD_CFG`.
- [`fixtures/host.spec.json`](fixtures/host.spec.json), [`fixtures/host.scenario.json`](fixtures/host.scenario.json), [`fixtures/host.settings.js`](fixtures/host.settings.js): a project protocol the lead answers and a `ci.green` check finishes, with two initial cases, the stub runner and the check command.
- [`fixtures/ack.spec.json`](fixtures/ack.spec.json), [`fixtures/ack.scenario.json`](fixtures/ack.scenario.json), [`fixtures/ack.settings.js`](fixtures/ack.settings.js): a work protocol whose writer's answer sends a `brief` (read ack) and an `ask` (answer ack) to the lead, with the `guild.send` hook.
- [`fixtures/check.sh`](fixtures/check.sh): a stand-in for the check command. It logs requests to `SCRATCH/checks.log` and answers ok once `SCRATCH/checks.green` exists.
- [`fixtures/plugin.scenario.json`](fixtures/plugin.scenario.json): two steps that need `input:guild.config-check` and expect `guild.team` = `alpha`.
