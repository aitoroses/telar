# Stdio plugins

An installation extends telar with stdio plugins. `--plugin <ns> --exec <bin> [--arg <v>...]` grants telar permission to launch that one command for namespace `<ns>`. The plugin prints a `declare` frame naming the points it fills, then answers each `call` frame with an `answer` or `error` frame, one JSON object per line (`docs/design/telar.stdio.v1.schema.json`). `apply`, `draft`, `check`, `answer`, `show`, `read` and `scenario explore` take these flags. `scenario explore` runs its seed scenario with them, so it drives a namespaced input fill. `apply` stores a trail whose hook observations a later replay reads back.

## Sub-features

- `plugin-fill` fills `input:guild.config-check` and the scenario's `guild.*` extension expectations pass.
- `plugin-config` passes the scenario's `config` to the plugin as `args.scenarioConfig`.
- `plugin-once` launches the plugin once per run and sends every call of that run to the same process.
- `plugin-replay` replays a stored trail with plugin observations in a separate process without launching the plugin.
- `plugin-error` turns a plugin `error` frame into a failed step that names the plugin's code and message.
- `plugin-flags` refuses malformed groups: an invalid namespace, `--exec` or `--arg` without `--plugin`, `--plugin` without `--exec`, an empty `--exec`, a duplicate namespace.

## How to get to it (user POV)

- Run `telar scenario explore <scenario> --depth <n> --plugin <ns> --exec <bin> [--arg <v>...]`.
- Run `telar apply --plugin <ns> --exec <bin> [--arg <v>...] --trail <file> [--spec <spec>] <inputs>`.

## Driving it with verify.sh

Preconditions: baseline. `plugin.scenario.json` has two steps that each call `input:guild.config-check` in namespace `guild` and expect `guild.team` = `alpha`. Below, `P` stands for `--plugin guild --exec "$SCRATCH/plugin.sh" --arg "$SCRATCH/calls.log"`. In zsh, keep `P` and `X` in arrays, because zsh does not split them.

- **Unsupported without plugin.** Run `$S run "$RUN" plugin-none scenario explore plugin.scenario.json --depth 1`. Stderr is `error: seed scenario plugin.scenario.json does not pass: Unsupported { ... }`, naming `input kind ... requires --plugin guild`, and `exit=2`.
- **Fill.** Run `$S run "$RUN" plugin-fill scenario explore plugin.scenario.json --depth 1 $P`. `exit=0` and the report has `"scenario":"verify/plugin-config-check"` and `"violations":[]`. A seed that does not pass exits 2, so `exit=0` proves both steps' `guild.*` expectations held.
- **One launch, two calls.** Copy the stub's record: `cp "$SCRATCH/calls.log" "$SCRATCH/calls.log.launches" "$RUN/"`. `calls.log` has 2 `call` frames, ids `s-1` and `s-2` with `stepIndex` 0 and 1, each with `"point":"input:guild.config-check"` and `"scenarioConfig":{"team":"alpha"}`. `calls.log.launches` has 1 line.
- **Error frame.** Write a copy without `team`: `jq '.config = {"other": 1} | .id = "verify/no-team"' "$SCRATCH/plugin.scenario.json" > "$SCRATCH/noteam.scenario.json"`. Run `$S run "$RUN" plugin-error scenario explore noteam.scenario.json --depth 1 $P`. Stderr has `does not pass: Failed` and `code=Some(\"BAD_CFG\"), reason=Some(\"config has no team\")`, and `exit=2`.
- **Replay without launch.** Build `two-misses.sqlite` with the `gate.sh` hook as in [Message acks](./acks.md). Its dump has 2 `extension-observed` rows (`hook:send`). Note `wc -l < "$SCRATCH/gate/launches"`, run `$S run "$RUN" plugin-replay scenario replay two-misses.sqlite` (`REPLAY_OK two-misses.sqlite: 2 cases, 17 entries`, `exit=0`), and the launch count is unchanged.
- **Bad flags.** With `X` = `scenario explore plugin.scenario.json --depth 1`, run each command below. Each exits 2 with the stderr shown, and no plugin launches.
  - `$S run "$RUN" flag-ns $X --plugin Guild --exec /bin/sh`: `error: invalid --plugin namespace "Guild": invalid identifier "Guild": must match ^[a-z][a-z0-9-]*$`.
  - `$S run "$RUN" flag-exec-alone $X --exec /bin/sh`: `error: --exec requires a preceding --plugin <ns>`.
  - `$S run "$RUN" flag-arg-alone $X --arg x`: `error: --arg requires a preceding --plugin <ns>`.
  - `$S run "$RUN" flag-no-exec $X --plugin guild`: `error: --plugin guild requires --exec <bin>`.
  - `$S run "$RUN" flag-empty-exec $X --plugin guild --exec ""`: `error: invalid --exec for --plugin guild: invalid command executable "": must be non-empty trimmed text without control characters`.
  - `$S run "$RUN" flag-dup $X --plugin guild --exec /bin/sh --plugin guild --exec /bin/sh`: `error: duplicate --plugin namespace guild`.

## Gotchas

- `apply` does not take namespaced extension inputs (`guild.config-check`), so an input fill is driven through `scenario explore`. `apply` drives hooks such as `hook:guild.send`.
- `scenario explore` exits 2 for bad flags, where other verbs exit 1.
- `--exec` and `--arg` are passed verbatim. Use absolute paths, since the plugin is not resolved against `SCRATCH`.
- The stub needs `jq` on `PATH`. Without it the plugin exits and the step fails.
- A plugin that writes anything but one JSON frame per line to stdout breaks the run. Send diagnostics to stderr.
- `calls.log` keeps growing across runs in one scratch. Copy it right after the run you are proving.
