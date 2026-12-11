# Check warnings

`telar check` runs the installation's optional `install:warn` hook after admission passes and prints each warning without failing. `check --json` and `check --all --json` carry `warnings`.

## Sub-features

- `warn-text` prints `WARN <path>: <message> (fix: <fix>)` beside `CHECKED ...` and exits 0.
- `warn-json` puts the warnings in `check --all --json`.
- `warn-absent` leaves an installation with no hook unchanged: `CHECKED ...`, no `WARN`, exit 0.
- `warn-degrade` turns a failing hook into a `WARN check.warn: ...` line, exit 0.
- `warn-scope` never calls the hook in `test` or `host --once`.

## How to get to it (user POV)

- Run `telar check` in an installation whose `defineInstallation` has `warn`.

## Driving it with verify.sh

Preconditions: baseline (`verify.sh build`). `bash .claude/skills/verify/fixtures/check-warn.sh <mode>` drives one run and cleans up. Modes: `warn`, `json`, `nohook`, `degrade`, `other-verbs`. The fills are `fixtures/warn.fills.js` and `fixtures/warn-fail.fills.js`.

## Gotchas

- The fills answer `install:warn` directly. They prove the CLI wiring, not the TypeScript `warn` option, which `packages/telar/tests/define-installation.test.ts` covers.
- Network degradation is proved through a failing fill, not a real network.
