<a id="telar"></a>

![Telar • Protocol engine](docs/assets/telar.svg)

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="packages/telar/README.md">TypeScript SDK</a> ·
  <a href="https://github.com/aitoroses/telar/releases">Releases</a> ·
  <a href="https://github.com/aitoroses/telar-guild">Guild</a>
</p>

# Who can move this work forward?

**Telar runs workflows shared by people and agents.** Write the rules in TypeScript. One binary checks each move, records the facts in SQLite and shows everyone whose turn it is.

Imagine a release waiting for review. The build is green. The author says it’s ready. Can it ship? That depends on the rule you wrote.

```ts
step("decide", {
  from: "open",
  to: "done",
  needs: [answer(reviewer, decision)],
  then: [set(requestData.note, fromAnswer("note"))],
})
```

Here, only a reviewer can finish the request. The answer must match the `decision` contract. The trail preserves what the reviewer decided and why, even after the agent session ends.

| What you need | What Telar gives you |
| --- | --- |
| Know what’s blocking a case | `telar case <id>` shows the next steps, required answers and checks. |
| Try a rule before adopting it | Scenarios exercise the same protocol against a simulated world. `telar explore` checks alternative paths. |
| Understand a decision later | `telar case <id> --story` tells the story. `telar replay` rebuilds state from the trail. |

## Quickstart

Install the binary on macOS arm64 or Linux x86_64 or arm64. Running a team requires no Node.js, package manager or source checkout.

```sh
curl -fsSL https://github.com/aitoroses/telar/releases/latest/download/install.sh | sh
```

The installer verifies the SHA-256 digest and writes to `~/.local/bin`. Set `TELAR_VERSION` to pin a release or `TELAR_INSTALL_DIR` to choose a directory. You can also [download a release](https://github.com/aitoroses/telar/releases) and verify its build attestation with `gh attestation verify <file> --repo aitoroses/telar`.

### Using a published installation

An **installation** is a set of protocols, roles and tests that Telar runs. [Guild](https://github.com/aitoroses/telar-guild#getting-started) is one for software teams. It takes a request through design, implementation, review and delivery.

In an empty directory, use the release tag from your chosen installation.

```sh
telar init github:<owner>/<repo>@<tag>
telar check
```

Edit `telar.config.ts` to connect your team. [Run an installation](docs/quickstart/run-an-installation.md) walks through the first host pass.

### Build your own

Try the reviewer example locally. The test opens a request called **Ship v1**, seats a reviewer and checks that the decision closes the case with the note **Ready**.

<details>
<summary><strong>Run the complete example with just the Telar binary</strong></summary>

Start in a fresh directory with `telar` on your `PATH`.

### 1. Define a minimal installation

Save the following as `installation.ts`.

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

### 2. Initialize the configuration

<!-- telar-walk:run -->
```sh
telar init ./installation.ts
```

This creates the team configuration, [a lock file](docs/reference/lock.md) and a `tsconfig.json` that points to the bundled editor types in `.telar/types/`.

### 3. Configure your team

Replace `telar.config.ts` with this configuration to give a human the reviewer seat.

<!-- telar-walk:file telar.config.ts -->
```ts
import { demo as installation } from "./installation.ts";

export default installation.config({
  name: "my-team",
  seating: {
    roles: {
      reviewer: { manual: true },
    },
  },
});
```

### 4. Check the configuration

<!-- telar-walk:run -->
```sh
telar check
```

Telar verifies the lock, checks the types, runs the scenario and replays its trail. Look for `CHECKED my-team` and `replay ok`. Try changing the expected note in the scenario to `Blocked`. Check again to see the mismatch, then restore `Ready`.

### 5. Run one host pass

<!-- telar-walk:run -->
```sh
telar host --once
```

<!-- telar-walk:run -->
```sh
telar status
```

Expect a paused host and no live requests. **Ship v1** ran in the scenario’s simulated world. The host keeps its own trail for real work. [Drive Telar](docs/quickstart/drive-telar.md) shows how to follow a live case.

</details>

## Commands

Run `telar context` to see which instance and seat a command will use. See the [CLI reference](docs/reference/cli.md) for all commands and flags.

| Who | Command | Purpose |
| --- | --- | --- |
| Team | `telar init <installation>` | Create the configuration and register a paused instance. |
| Anyone | `telar use <instance>` · `telar context` | Choose an instance and confirm which one is active. |
| Operator | `telar pause` · `telar resume` | Control which instances the shared host runs. |
| Team | `telar update` · `telar check` | Refresh pinned imports and validate a change. |
| Author | `telar build` | Package an installation and its types for distribution. |
| Author | `telar test` · `telar explore` | Run scenarios and explore alternative paths. |
| Operator | `telar host --once` | Run a single host pass. Omit the flag for a continuous host. |
| Operator | `telar replay` | Rebuild state from the trail. |
| Anyone | `telar status` · `telar query` | Inspect open work or read a view defined by the installation. |
| Seat | `telar show` · `telar read <message>` | See what you owe and read a message. |
| Seat | `telar answer <case> [file]` | Get a draft or submit a typed answer. Add `--dry-run` to validate it first. |

## Further reading

- **Learn the model** with [cases and trails](docs/learn/01-why-telar.md), [protocols and needs](docs/learn/02-protocols-and-needs.md) and [roles and seats](docs/learn/03-roles-seats-and-views.md).
- **Join a team** and [work as a seat](docs/quickstart/work-as-a-seat.md), or learn how to [operate the host](docs/reference/host.md).
- **Write an installation** with the [authoring guide](docs/quickstart/build-an-installation.md), [TypeScript SDK](packages/telar/README.md) and [score example](examples/score/README.md).
- **Connect real systems** with [observers](docs/reference/observers.md), [actions](docs/reference/actions.md) and [runners](docs/reference/runners.md). [Grants](docs/learn/04-world-and-powers.md) define what each plugin can access.

## Contributing

Start with the [glossary](GLOSSARY.md), [architecture](docs/structure.md) and [decision records](docs/adr/). Read the [speed rules](AGENTS.md#speed) before opening a PR. Run `just check` for the affected work or `just test --all` for the full test suite. [Diagnose a slow check](docs/guides/diagnose-a-slow-check.md) to compare the same work locally and in CI.

CI's `check (lint)` job also runs Clippy for the shipped `aarch64-apple-darwin` target, so a change that breaks only the macOS build fails before merge. Run the same check on Linux:

```sh
rustup target add aarch64-apple-darwin
TELAR_CHECK_DARWIN=1 just lint
```

The check covers the whole workspace with all targets. It builds into `target/darwin-check` and uses `scripts/darwin-cc.sh` as the target's C compiler. That script writes empty objects, so the check proves Rust types, `cfg` code and lints only. It links nothing and runs nothing. The macOS release build still compiles the C code, links the binary and runs it.

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE)
