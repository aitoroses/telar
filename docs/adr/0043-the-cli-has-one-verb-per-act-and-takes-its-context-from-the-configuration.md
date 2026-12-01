# ADR 0043: The CLI has one verb per act and takes its context from the configuration

## Status

Amended. User, 2026-11-29. Built verb by verb; until each lands, `telar --help` and skills/telar describe the verbs the binary has.

## Decision

The context comes from `telar.config.ts` in the working directory, the installation's home, and `TELAR_SEAT`. No verb takes a flag for the trail, the spec, the installation or a plugin.

| Who | Verb | Act |
|---|---|---|
| Team | `telar init <installation>` | Writes a starting `telar.config.ts`, `telar.lock` and `tsconfig.json` |
| Team, CI | `telar check` | Locks the imports, checks the types, runs the installation's admission and telar's admission of the generated spec, runs the installation's pack against this configuration on a fake world, and replays |
| Operator | `telar adopt` | Shows the version change (the cases hash, the roster hash, the open cases per version, the one migration if there is one), then adopts it as an action of the governing class ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)) |
| Operator | `telar host [--once]` | Runs the installation, and creates its home on the first run |
| Seat | `telar show` | The seat's debts, cases and messages (`telar.show/1`). With no `TELAR_SEAT`, it shows the host view |
| Operator | `telar show <query>` | Runs a query the installation declares ([ADR 0038](0038-telar-runs-the-queries-an-installation-declares.md)) read-only on the home's trail and prints its decoded rows. Refused under `TELAR_SEAT`, because a query reads every case |
| Seat | `telar read <message>` | Prints the message and records the read |
| Seat | `telar answer <case> [file]` | With no file, prints the draft. With a file, checks and submits. `--dry-run` only checks |
| Author | `telar build <module.mjs> <types.d.mts> [--out <dir>]` | Packs and verifies the installation into `<name>.telar.json` (`telar.bundle/1`, [docs/design/telar.bundle.v1.schema.json](../design/telar.bundle.v1.schema.json)). It embeds no bundler: the npm package `telar` makes the module |
| Author, debug | `telar test`, `telar replay`, `telar explore` | Scenarios, replay and exploration |

A terminal gets a rendered view, and a pipe gets JSON. A refusal is `{"code","message","fix"}`. The skill's table of codes is generated from the code list.

## Consequences

- Deleted as each verb lands: `--plugin`, `--exec`, `--arg`, `--trail`, `--spec`, `--installation` and `--json`; the `draft` and `check` verbs; the `scenario` namespace; and `apply` as a user verb.
- [ADR 0036](0036-a-trail-shows-each-seat-and-its-host-only-what-the-engine-queries-return.md) §7 is deleted when `--plugin` leaves.

## Amended

[ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) amends the verbs: `telar show` is always the seat view and `telar status` is the host view, and both read the trail directly. `telar use` and `telar context` set and print the active instance, `telar update` rewrites the lock, `telar query <name> [args]` replaces `telar show <query>`, and `telar build` writes the bundle. The context comes from `TELAR_SEAT`, the runner's identity, `telar.config.ts` walking up, or `telar use`, and a person without a seat may pass `--seat`.
