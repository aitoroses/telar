# telar

`telar` is a single binary that runs typed protocols over a trail of facts. Installations write their protocols on `telar/spec` and ship as one `<name>.telar.json` bundle. Teams write a `telar.config.ts` that imports a bundle, and `telar` type-checks, locks, tests and hosts it with no Node, package manager or telar source required.

## Quickstart

Install `telar` (macOS arm64, Linux x86_64 or arm64). The script downloads the release binary, checks its sha256 and puts it in `~/.local/bin`; set `TELAR_VERSION=vX.Y.Z` to pin a version or `TELAR_INSTALL_DIR` to choose the folder:

```sh
curl -fsSL https://github.com/aitoroses/telar/releases/latest/download/install.sh | sh
```

Every release asset has a build attestation: `gh attestation verify <file> --repo aitoroses/telar`.

Then start in an empty directory with `telar` on your `PATH`.

### 1. Define a minimal installation

Save `installation.ts` with one protocol on `telar/spec` and one scenario on `telar/scenario`:

<!-- telar-walk:file installation.ts -->
```ts
import { scenario } from "telar/scenario";
import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  set,
  step,
  t,
} from "telar/spec";

const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const decision = contract("decision", {
  approved: t.boolean(),
  note: t.string({ nonEmpty: true }),
});
const requestData = fields({
  title: t.string({ nonEmpty: true }),
  note: engine(t.optional(t.string({ nonEmpty: true }))),
});
const request = protocol("request", {
  data: requestData,
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("decide", {
      from: "open",
      to: "done",
      needs: [answer(reviewer, decision)],
      then: [set(requestData.note, fromAnswer("note"))],
    }),
  ],
});

export const demo = defineInstallation({
  name: "demo",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: ops,
      roles: [reviewer],
      classes: [ops],
      root: request,
      protocols: [request],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "demo/request-decided",
      title: "reviewer decides a request",
      stories: ["story-1"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$r", { protocol: request, data: { title: "Ship v1" } })
      .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
      .answer(
        { case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } },
        {
          expect: {
            states: { $r: "done" },
            phases: { $r: "closed" },
            data: { $r: { note: "Ready" } },
          },
        },
      )
      .build(),
  ],
});

export const { declare, call } = demo;
```

### 2. Build the bundle

telar loads an installation only from a bundle. An author makes one with the npm package `@aitoroses/telar`, at the version that `telar --version` prints, installed under the name `telar` so that `telar/spec` resolves:

<!-- telar-walk:module installation.ts installation.mjs -->
```sh
pnpm add -D telar@npm:@aitoroses/telar@<version>
pnpm exec telar-module installation.ts --out installation.mjs
```

`telar-module` bundles the installation into one ES module, keeps `telar/*` external, and stamps the SDK version it came from. Write the types a team sees in `installation.d.mts`:

<!-- telar-walk:file installation.d.mts -->
```ts
export declare const demo: {
  config(settings: { readonly name: string }): { readonly name: string };
};
```

Then pack both into `demo.telar.json`. `telar build` checks that the module loads, exports the installation under its name, imports only `telar/*` and came from this telar's SDK, and that the types type-check:

<!-- telar-walk:run -->
```sh
telar build installation.mjs installation.d.mts
```

### 3. Initialize the configuration

From here on a team needs only `telar` and the bundle:

<!-- telar-walk:run -->
```sh
telar init ./demo.telar.json
```

This writes three files:

- `telar.config.ts` — your team's configuration importing the bundle;
- `telar.lock` — the sha256 lock of each imported installation ([The lock](docs/reference/lock.md));
- `tsconfig.json` — editor type paths pointing at `telar/spec`, `telar/std` and `telar/scenario` in `.telar/types/`, which init writes beside it and every `telar update` rewrites from the binary. Every path is relative, so the team commits both.

It also writes the bundle's types to `demo.telar.d.json.ts`, where the editor and `telar check` find them for `import … from "./demo.telar.json"`.

### 4. Configure your team

Edit `telar.config.ts` to name your installation:

<!-- telar-walk:file telar.config.ts -->
```ts
import { demo as installation } from "./demo.telar.json";

export default installation.config({ name: "my-team" });
```

### 5. Check the configuration

<!-- telar-walk:run -->
```sh
telar check
```

`telar check` verifies `telar.lock`, checks types with `tsrs`, admits the compiled spec, runs the installation's scenario pack on a fake world, and replays the trail. It never writes the lock: after you change an installation import, `telar update` pins it again and prints each old and new hash:

```text
CHECKED my-team (1 scenarios, replay ok, cases <sha256>)
```

### 6. Run one host pass

<!-- telar-walk:run -->
```sh
telar host --once
```

On the first run, `telar host` creates the installation's home under XDG (`config`, `data/trail.sqlite`, `state`) and runs one pass. It holds `host.lock` in the state directory while it runs, so a second host on the same installation is refused with `HOST_RUNNING`.

Read the host view, read-only on the trail:

<!-- telar-walk:run -->
```sh
telar status
```

```json
{"awaitedChecks":[],"endedSeats":[],"format":"telar.show/1","nextDeadline":null,"openReceipts":[],"seats":[],"stuckSeats":[],"unreadSeats":[],"unseatedDebts":[],"view":"host"}
```

Set `TELAR_SEAT=<name>/<seat>` to view a seat's debts, cases and messages with `telar show`, read messages with `telar read <message>`, and submit answers with `telar answer <case> [file]`.

## Using a published installation

To adopt a published installation instead of a local bundle, pass its GitHub Release tag to `telar init`. The release must carry exactly one `*.telar.json` asset, the bundle that `telar build` wrote; telar downloads it, pins its sha256 in `telar.lock`, and keeps it in `~/.cache/telar/installations/` by that hash:

```sh
telar init github:<owner>/<repo>@<tag>
telar check
telar host
```

## Commands

Every verb runs from any directory. It finds its instance from `TELAR_SEAT`, then `telar.config.ts` found by walking up from the working directory, then the instance chosen with `telar use` ([ADR 0043](docs/adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md), [ADR 0051](docs/adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)):

| Who | Command | Purpose |
|---|---|---|
| Team | `telar init <installation>` | Writes starting `telar.config.ts`, `telar.lock` and `tsconfig.json` |
| Anyone | `telar use <instance>` | Makes an instance the active one, for commands run outside its configuration directory |
| Anyone | `telar context` | Prints the instance and seat a command resolves to here, and by which rule |
| Team | `telar update` | Pins the installation imports again in `telar.lock` and refreshes their editor types |
| Team, CI | `telar check` | Verifies the lock, checks types, admits the spec, runs scenarios and replays. It never writes the lock |
| Author, CI | `telar build <module.mjs> <types.d.mts> [--out <dir>]` | Packs the installation's module and types into `<name>.telar.json` (`telar.bundle/1`, canonical JSON). It checks that the module loads and exports the installation under its declared name, that both import only `telar/spec`, `telar/std` and `telar/scenario`, and that the types type-check. `telar-module` from the npm package `@aitoroses/telar`, installed as `telar` with `pnpm add -D telar@npm:@aitoroses/telar@<version>`, makes the module |
| Author, CI | `telar test` | Runs every scenario the installation's `test` returns, concurrently, and checks each trail proof's SQL rows against the trail. A test with `failsWith` must fail, and its failure must contain that text: it prints `HELD`, and it fails the run if it passes or fails another way |
| Author, debug | `telar explore --depth <n>` | Explores every world the installation's scenarios reach and prints one `telar.explore.v1` report per scenario |
| Operator | `telar host [--once]` | Creates the installation home and runs the host loop (or one pass) under `host.lock` |
| Operator | `telar adopt` | Adopts the current locked spec version onto an existing trail |
| Operator, seat | `telar replay` | Replays the installation's trail from its home |
| Operator | `telar status` | Shows the host view, read-only on the trail |
| Operator | `telar query <name> [args]` | Runs a query the installation lists (std ships `cases` and `case-story <id>`) read-only on the trail, as the seat's view under `TELAR_SEAT` |
| Seat | `telar show` | Shows the seat's debts, cases and messages |
| Seat | `telar read <message>` | Prints a message and records the read |
| Seat | `telar answer <case> [file]` | Prints a draft (no file) or checks and submits an answer (`--dry-run` checks only) |

## Further reading

- [GLOSSARY.md](GLOSSARY.md) defines core concepts and vocabulary.
- [docs/what-you-can-build.md](docs/what-you-can-build.md) explains patterns built on the three needs.
- [docs/reference/lock.md](docs/reference/lock.md) describes `telar.lock/1`, what it pins, and which verb writes it.
- [docs/reference/runners.md](docs/reference/runners.md) describes the runner shape, `telar.std/runner/claude-code/1`, typing chain, and refusals.
- [docs/reference/observers.md](docs/reference/observers.md) describes standard observers, evidence shape, and readings vocabulary.
- [docs/reference/actions.md](docs/reference/actions.md) describes `defineAction`, admission, grants, and the std actions.
- [docs/how-to/write-an-action.md](docs/how-to/write-an-action.md) walks through writing, proving and wiring an installation action.
- [docs/reference/evaluators.md](docs/reference/evaluators.md) describes installation evaluators, the evaluator contract, and why std evaluators and validators are core vocabulary.
- [docs/how-to/write-an-evaluator.md](docs/how-to/write-an-evaluator.md) walks through writing, proving and wiring an installation evaluator.
- [docs/reference/queries.md](docs/reference/queries.md) describes declared queries and the std queries an installation can list.
- [docs/how-to/declare-a-query.md](docs/how-to/declare-a-query.md) walks through declaring and testing a query on a scenario trail.
- [docs/reference/trail.md](docs/reference/trail.md) describes `telar.trail/1` tables and fact kinds.
- [docs/how-to/write-a-runner.md](docs/how-to/write-a-runner.md) walks through writing and testing an installation runner against a fake binary.
- [docs/reference/git-workspace.md](docs/reference/git-workspace.md) describes `gitWorkspace`: a bare repo per id, a worktree per seat, the fetch lock, and its grant.
- [docs/how-to/give-a-seat-a-git-workspace.md](docs/how-to/give-a-seat-a-git-workspace.md) walks through preparing a seat's worktree in a runner and removing it.
- [docs/structure.md](docs/structure.md) explains structural rules A1 to A7.
- [docs/adr/](docs/adr/) holds architecture decision records.
- [packages/telar/README.md](packages/telar/README.md) documents the `telar/spec`, `telar/std`, and `telar/scenario` authoring API.
- [examples/score/README.md](examples/score/README.md) walks through the bundled installation example.
