# Diagnose a slow check

Find the step that delays feedback. Show that it finishes sooner while exercising the same behavior.

## What it assumes

Start in the repository root with the [development tools](../../AGENTS.md) installed.
For host tests, read about [installations](../learn/01-why-telar.md#installation),
[seats](../learn/03-roles-seats-and-views.md#seat) and [scenarios](../learn/05-versions-and-queries.md#scenario).

## 1. Identify what ran

```sh
just test --plan
time just check
```

Save the plan and the lines that start with `[check]`. The local clock spans
formatting, lint, the selected tests and hygiene. If the notice appears during
hygiene, check how long the earlier steps took. The named step was active
when the clock crossed the threshold. Another step may have used most of the time.

Read the [timer decision](../adr/0052-ci-workflows-hold-a-fast-shape.md#feedback-on-slow-checks)
before changing a limit. The notice preserves the exit status. A failed test
still fails the run. In [CI](../../.github/workflows/ci.yml), time the command
from the notice with its flags. Parallel jobs overlap. Queue and setup time
appear separately in Actions.

## 2. Compare equal work

```sh
time just test --all
```

Use this command on both revisions to measure the full **test** phase.
For the whole **check**, compare `time just check` only when both plans
select the same work. Record the base commit and any local edits.
A clean checkout can select `none`. A Markdown edit can select Rust tests
when code reads that file. The [planner tests](../../scripts/test-plan-test.sh)
show which inputs trigger each path. The timer only prints this guide's path.
[Hygiene](../../scripts/check-test.sh) checks the notice and its destination.
Editing the guide alone leaves Rust out of the plan.

Keep the machine, toolchain, worker limits and build directories fixed.
Separate the first build from warm runs. Alternate base, change, change,
base to expose drift. Save all four wall times and the test counts.
A run that stopped early tells you where to debug. Leave it out of speedup calculations.

## 3. Follow the expensive step

| Observation | First place to look | What to preserve |
| --- | --- | --- |
| Cargo spends most of the run compiling | Compare Cargo's build time with the Nextest summary. Check whether a tool changed the target directory or build inputs. | Keep [seat storage checks](../../scripts/check-cargo-output.sh) and the original flags. |
| A small edit runs the whole workspace | Trace the file through [input selection](../../scripts/test-inputs.sh) and the [dependency walk](../../scripts/test.sh). | Cover the consumer and its dependents. Unknown inputs still select everything. |
| Small tests spend most of their time starting a host | Count CLI launches per fixture. See the [fixture helpers](../../crates/telar-cli/tests/suite/support/mod.rs). | Each world owns its state. Keep a real initialization test for each equivalent fixture. |
| A test waits for a seat or a host pass | Observe the committed state, subscribe, then check again. Use the [scheduling decision](../adr/0052-ci-workflows-hold-a-fast-shape.md#feedback-on-slow-checks) for macOS. | A wakeup is a reason to read again. Assert the original condition and keep the real watcher tests. |
| Rust finishes quickly but the test phase continues | Compare the SDK, examples and script timings in the [test runner](../../scripts/test.sh). | They can overlap after Nextest. Keep every failure visible to the parent process. |

For a slow Rust case, look up its group in the [Nextest configuration](../../.config/nextest.toml).
A test that occupies every thread delays the entire queue. Reproduce it alone,
then in its group. If only the group is slow, count competing processes and
filesystem writes before increasing concurrency.

On Linux, slow writes can dominate host tests. On a private developer
checkout, try an executable, memory-backed filesystem with ample free
space for disposable fixtures. Check `findmnt -T /dev/shm` and
`df -h /dev/shm` first. Skip this experiment on a seat, in CI, with an
assigned temporary directory, or on a small or `noexec` mount.

```sh
(
  set -eu
  test -z "${TMPDIR:-}${TELAR_SEAT:-}${CI:-}"
  scratch=$(mktemp -d /dev/shm/telar-check.XXXXXX)
  trap 'rmdir "$scratch"' EXIT
  export TELAR_EXPLORE_LOCK="${TELAR_EXPLORE_LOCK:-/tmp/telar-explore.lock}"
  export TMPDIR="$scratch"
  time just check
)
```

This keeps the [exploration lock](../../scripts/explore-lock.sh) shared
with other runs. Leave Cargo's build directories in place. Compare test
names and counts, then repeat on disk. A memory-backed run cannot measure
storage durability or disk latency. If `rmdir` reports leftover fixtures,
inspect them for unfinished workers. In a [host test](../../crates/telar-cli/src/cli/lib/host_runner_test.rs),
`join_turns()` selects how the next pass runs. Run that pass and check the
pool is empty before dropping the fixture.

## 4. Remove repeated work

Pick the smallest unit whose inputs stay constant. Three examples show where to stop.

- **One parse per module.** The [module collector](../../crates/telar-cli/src/cli/lib/config_modules.rs)
  keeps imports and exported names together. A fresh collection still reads the source and verifies pinned imports.
- **One scan per new fragment.** The [socket reader](../../crates/telar-powers/src/files/lib/socket.rs)
  remembers the first newline. Exercise split lines, consecutive lines and the size limit together.
- **One count per pending row.** The [transcript stage](../../packages/telar/src/std/claude-transcript-stage.ts)
  counts bytes on append. After transfer, reduction can release individual blocks.
  Compare retained bytes at each boundary as well as the final history.

For a slow scenario generator, time the first yield of each pack separately.
A generator may build the whole pack before returning one item. Separate
that work from converting the result to JSON and decoding it in Rust.

When expected rows need the cases version, call
[`casesHashOf`](../reference/scenario.md#caseshashof) on the inline spec.
The [SDK](../../packages/telar/src/scenario/cases-hash.ts) sorts the keys
and generates canonical text. The [embedded runtime](../../crates/telar-js/src/plugin/lib/digest.rs)
hashes up to 1 MiB of UTF-8 per call. Larger inputs and hosts without that
helper use the portable implementation. Keep both paths in agreement with
the engine. If a pack reuses a spec object, its contents can still change
between yields. Caching by object identity can silently reuse an old version.

### When the Linux release spends seconds in the kernel

Compare the same installation with two release builds for the same target.
On Linux, run `/usr/bin/time -v /absolute/path/to/telar test` from the
installation directory. Repeat with `explore --depth 2`. Check system CPU
time, voluntary context switches and peak resident memory alongside wall time.
More workers can make contention worse.

The [CLI](../../crates/telar-cli/src/main.rs) uses mimalloc for Rust.
Native code such as QuickJS also calls C allocation functions. The
[static musl build](../../crates/telar-cli/Cargo.toml) routes both through
mimalloc to avoid contention between workers. A GNU build on the same
host exercises a different allocator path. Compare peak memory too, since
the allocator can keep more pages resident.

Keep QuickJS memory accounting enabled. Run the
[streaming pack test](../../crates/telar-cli/tests/suite/test_cli.rs) with
the release target on a matching runner. The oversized single reply must
still fail and the streamed pack must still pass. For example, on x86-64
Linux with the musl target and compiler installed, run the following from
the repository root after the [Cargo output check](../../AGENTS.md#cargo-output).
Look for `override` in the feature list and one passing test.

```sh
target=x86_64-unknown-linux-musl
cargo tree --locked -p telar-cli --target "$target" -e features -i mimalloc
cargo test --locked --release -p telar-cli --target "$target" --test suite \
  test_cli::tests::streaming_pack_above_quickjs_limit_passes_telar_test -- --exact
```

### When status slows down with deeper directories

Measure the published target. With Rust 1.100.0 on Linux, `DirEntry::metadata`
resolves a full path on musl and uses the open directory on GNU. A local
GNU build can hide the cost of resolving the same parent for every file.
Telar's [directory cursor](../../crates/telar-powers/src/files/lib/cursor.rs)
uses the enumeration handle for each metadata lookup and skips symbolic
links. The [rename test](../../crates/telar-powers/src/files/lib/cursor_test.rs)
checks that the metadata still belongs to the directory being read.

To isolate the cost, move the same tree of empty files between a shallow
and a deep directory in an isolated installation. Give both parent paths
the same byte length and keep both directories in place. Alternate the order
of `telar status --all --json` runs. Compare the change in elapsed time
with repeated runs of the same binary. Check the disk totals and the rest of
the output, allowing only the clock and ages to vary.

## Complete result

Include the selected plan, commits, exact command, cache state, worker limits,
wall times, pass and skip counts, and the behavior that could have regressed.
Report the focused test and the full test phase separately. Run `just check`
again before review. If the full run still triggers the notice, name the
remaining slow step.
