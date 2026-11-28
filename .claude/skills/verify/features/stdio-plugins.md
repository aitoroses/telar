# Stdio plugins

An installation extends a scenario run with stdio plugins. `--plugin <ns> --exec <bin> [--arg <v>...]` grants telar permission to launch that one command for namespace `<ns>`. The plugin prints a `declare` frame naming the points it fills, then answers each `call` frame with an `answer` or `error` frame, one JSON object per line (`docs/design/telar.stdio.v1.schema.json`).

## Sub-features

- `plugin-fill` fills `input:guild.config-check` and the scenario's `guild.*` extension expectations pass.
- `plugin-config` passes the scenario's `config` to the plugin as `args.scenarioConfig`.
- `plugin-once` launches the plugin once per run.
- `plugin-replay` replays the stored trail in a separate process without launching the plugin.
- `plugin-error` turns a plugin `error` frame into a failed step that names the plugin's code and message.
- `plugin-flags` refuses malformed groups: an invalid namespace, `--exec` or `--arg` without `--plugin`, `--plugin` without `--exec`, an empty `--exec`, a duplicate namespace.

## How to get to it (user POV)

- Run `telar scenario run --plugin <ns> --exec <bin> [--arg <v>...] [--trail <file>] -- <scenario>`.

## Driving it with verify.sh

Preconditions: baseline. `plugin.scenario.json` needs namespace `guild` and expects `guild.team` = `alpha`.

- **Unsupported without plugin.** Run `verify.sh run "$RUN" plugin-none scenario run plugin.scenario.json`. `exit=2` and stderr has `requires --plugin guild`.
- **Fill with trail.** Run `verify.sh run "$RUN" plugin-run scenario run --plugin guild --exec "$SCRATCH/plugin.sh" --arg "$SCRATCH/calls.log" --trail plugin.sqlite -- plugin.scenario.json`. Stdout is `PASSED plugin.scenario.json (verify/plugin-config-check, 1 steps, replay ok)` and `exit=0`.
- **Plugin record.** Copy the stub's record: `cp "$SCRATCH/calls.log" "$SCRATCH/calls.log.launches" "$RUN/"`. `calls.log` has one `call` frame with `"point":"input:guild.config-check"` and `"scenarioConfig":{"team":"alpha"}`. `calls.log.launches` has 1 line.
- **Trail.** Run `verify.sh trail "$RUN" plugin.sqlite`. The dump has 1 fact.
- **Replay without launch.** Run `verify.sh run "$RUN" plugin-replay scenario replay plugin.sqlite`. Stdout is `REPLAY_OK plugin.sqlite: 0 cases, 1 entries` and `exit=0`. `calls.log.launches` still has 1 line.
- **Error frame.** Write a copy without `team`: `jq '.config = {"other": 1} | .id = "verify/no-team"' "$SCRATCH/plugin.scenario.json" > "$SCRATCH/noteam.scenario.json"`. Run `verify.sh run "$RUN" plugin-error scenario run --plugin guild --exec "$SCRATCH/plugin.sh" --arg "$SCRATCH/calls.log" -- noteam.scenario.json`. Stderr has `FAILED` and `code=Some("BAD_CFG"), reason=Some("config has no team")`, and `exit=1`.
- **Bad flags.** Run `verify.sh run "$RUN" plugin-bad-ns scenario run --plugin Guild --exec /bin/sh plugin.scenario.json`. Stderr has `invalid --plugin namespace` and `exit=1`.

## Gotchas

- Put plugin flags before `--` and the scenario after it. A path given between `--plugin` and `--exec` ends the group and the run fails with `requires --exec`.
- `--exec` and `--arg` are passed verbatim. Use absolute paths, since the plugin is not resolved against `SCRATCH`.
- The stub needs `jq` on `PATH`. Without it the plugin exits and the step fails.
- A plugin that writes anything but one JSON frame per line to stdout breaks the run. Send diagnostics to stderr.
