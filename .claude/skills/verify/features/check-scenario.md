# Check scenarios

`telar check scenario <paths...>` loads each `telar.scenario/1` file, resolves its spec, and validates it without running it. A directory expands to its `*.scenario.json` files in sorted order.

## Sub-features

- `check-valid` prints `VALID <path>: <id> (<n> steps)` and exits 0.
- `check-invalid` prints `INVALID <path>:` and one indented `<json-path>: <message>` line per issue on stderr, and exits 1.
- `check-dir` expands a directory and reports each file. Any invalid file makes the exit 1.
- `check-missing` reports a path that does not exist as `error: <path>: file not found under granted root` and exits 1.

## How to get to it (user POV)

- Run `telar check scenario <file.scenario.json>`.
- Run `telar check scenario <dir>`.

## Driving it with verify.sh

Preconditions: baseline.

- **Valid file.** Run `$S run "$RUN" check-valid check scenario t2-gated-check.scenario.json`. Stdout is `VALID t2-gated-check.scenario.json: t2/check-gated-release (8 steps)` and `exit=0`.
- **Invalid file.** Run `$S run "$RUN" check-invalid check scenario invalid.scenario.json`. Stderr has `INVALID invalid.scenario.json:` and `steps[0].input.kind: string does not match pattern`, and `exit=1`.
- **Directory.** Run `$S run "$RUN" check-dir check scenario "$SCRATCH"`. Stdout has `VALID` lines for `plugin.scenario.json` and `t2-gated-check.scenario.json`, stderr has `INVALID .../invalid.scenario.json:`, and `exit=1`.
- **Missing.** Run `$S run "$RUN" check-missing check scenario missing.scenario.json`. Stderr is `error: missing.scenario.json: file not found under granted root: missing.scenario.json` and `exit=1`.

## Gotchas

- A directory path, `.` or absolute, reports each file as `<directory name>/<file>`, for example `VALID telar-verify.AbC123/plugin.scenario.json: ...`. Match on the file name and id, not the full display path.
- A file without the `.scenario.json` suffix is ignored by directory expansion but checked when named directly.
- `check` does not run steps. A scenario can be `VALID` and still fail or be `UNSUPPORTED` under `telar test` or as a `scenario explore` seed.
