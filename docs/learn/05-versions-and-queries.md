# 05. Versions and queries

Running an [installation](01-why-telar.md#installation) over weeks creates four operational problems: separating durable state from personal configuration, changing rules while [cases](01-why-telar.md#case) are still open, reading metrics from the [trail](01-why-telar.md#trail) without mutating it, and testing protocol behavior before deployment.

## Instance

An **instance** is one [installation](01-why-telar.md#installation) running on one machine under the name its configuration gives ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).

Each instance owns three per-instance XDG folders separated by durability: `config` (registration pointing to the configuration directory), `share` (durable `trail.sqlite` and `artifacts/`), and `state` (regenerable locks, logs, runner state, and installation-owned directories). Deleting `state` while no host runs loses no fact. Downloaded installation bundles live separately in a shared `cache` folder keyed by hash rather than by instance.

## Home Repo

A **Home Repo** is a person's own repository of context ([ADR 0042](../adr/0042-a-team-writes-telar-config-ts-and-telar-locks-and-homes-the-installation.md), [ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).

It holds `telar.config.ts` and `telar.lock` ([The lock](../reference/lock.md)) beside the person's instructions, docs, and skills. `telar` reads the Home Repo and never writes its instructions. Ordinary CLI resolution picks the [instance](#instance) in order from `-i`/`--instance`, `TELAR_SEAT`, `telar.config.ts` walking up from the working directory, or the default chosen with [`telar use`](../reference/cli.md#telar-use). On seat verbs ([`telar show`](../reference/cli.md#telar-show), [`telar read`](../reference/cli.md#telar-read), [`telar answer`](../reference/cli.md#telar-answer)), a qualified `--seat <instance>/<seat>` bypasses ordinary resolution and supplies both instance and seat directly (refused if `TELAR_SEAT` conflicts). When neither `--seat` nor `TELAR_SEAT` names a seat, seat verbs resolve the instance first and then look for a matching [runner](04-world-and-powers.md#runner) `identity` inside it ([Seat runners](../reference/runners.md#shape)).

## Granted root

A **granted root** is a folder under an [instance](#instance)'s `state/<name>/roots/` directory that `telar` grants to the [installation](01-why-telar.md#installation) and its [runners](04-world-and-powers.md#runner) ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).

The `process` and `files` [powers](04-world-and-powers.md#powers-and-grants) may work inside granted roots listed under `roster.grants[<namespace>].roots`, and the host passes each granted root's absolute path in `powers.roots`. What an installation stores there, such as worktrees or scratch files, belongs to the installation rather than to `telar`.

## Version

A **version** is one state of an [installation](01-why-telar.md#installation)'s spec, named by the SHA-256 content hash of its canonical JSON, split into two parts ([ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md), [ADR 0009](../adr/0009-a-version-has-a-cases-part-and-a-roster-part.md)):

- **Cases part** ([protocols](01-why-telar.md#protocol), [classes](02-protocols-and-needs.md#class), [schemas](02-protocols-and-needs.md#schema), [effects](02-protocols-and-needs.md#effect)): every fact on the [trail](01-why-telar.md#trail) carries its cases hash. An open [case](01-why-telar.md#case) runs the cases version it started on until it can move to the adopted version: [`telar update`](../reference/cli.md#telar-update) and [`telar host`](../reference/cli.md#telar-host) both move it, with one `case-moved` fact, as soon as the move is total, and leave it pinned with the reason otherwise ([Case moves](../reference/trail.md#case-moves)).
- **Roster part** (seating, caps, and [grants](04-world-and-powers.md#powers-and-grants)): applies to every open case at once so revoking a grant or changing a seat reaches active work immediately.

An installation's optional live `rules` sit outside both hashes so every case sees the current rules immediately; see [Trail](../reference/trail.md#storage-and-tables) for how rules are persisted.

## Migration

A **migration** moves open [cases](01-why-telar.md#case) from the previous [version](#version) to the next, mapping each old state to a new state and each case's data to its new [schema](02-protocols-and-needs.md#schema) ([ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).

A migration must be total or it is refused, and it is removed once no open case remains on the previous version. The data half exists today: a protocol names an [upcaster](../reference/upcasters.md) that rewrites a case's data when the adopted schema rejects it, and the move records the result ([Upcasts](../reference/trail.md#upcasts)). State renames do not exist yet.

## Adoption

**Adoption** makes a [version](#version) govern new [cases](01-why-telar.md#case) by recording `spec-adopted` on the [trail](01-why-telar.md#trail) ([ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).

Reverting an adoption sends new cases back to the previous version without needing a backward [migration](#migration), because a case moves forward only, to the adopted [version](#version). For automatic adoption on file changes and compatibility checks with [`telar host`](../reference/cli.md#telar-host) and [`telar check`](../reference/cli.md#telar-check), see [Live reload and auto-adoption](../reference/host.md#live-reload-and-auto-adoption).

## Query

A **query** reads an [instance](#instance)'s [trail](01-why-telar.md#trail) ([Trail](../reference/trail.md)) through a single read-only SQL `SELECT` statement with a synchronous Standard Schema v1 row decoder ([ADR 0038](../adr/0038-telar-runs-the-queries-an-installation-declares.md)).

Declare a view with [`defineView`](../reference/queries.md#defineview) and list it in the installation. Views can read [`facts`](../reference/trail.md#facts) and spec-artifact tables ([Trail](../reference/trail.md#storage-and-tables)) alongside the computed [read-model tables](../reference/queries.md#the-read-model) (cases, debts, and clock). When run under a [seat](03-roles-seats-and-views.md#seat), a view sees only the cases permitted by that seat's [view](03-roles-seats-and-views.md#view) ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)).

```ts
import { defineView, type StandardSchema, type ViewRowSchema } from "telar/spec";

const nonEmpty: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) =>
      typeof raw === "string" && raw.length > 0
        ? { value: raw }
        : { issues: [{ message: "must be non-empty" }] },
  },
};

const countRow: ViewRowSchema<{ readonly kind: string; readonly total: number }> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) => {
      const kind: unknown =
        typeof raw === "object" && raw !== null ? Reflect.get(raw, "kind") : undefined;
      const total: unknown =
        typeof raw === "object" && raw !== null ? Reflect.get(raw, "total") : undefined;
      return typeof kind === "string" && typeof total === "number"
        ? { value: { kind, total } }
        : { issues: [{ path: ["total"], message: "expected kind and number" }] };
    },
  },
};

export const factsByKind = defineView({
  name: "facts-by-kind",
  summary: "Count facts of one kind",
  args: { kind: { schema: nonEmpty, description: "fact kind such as case-opened" } },
  sql: "SELECT :kind AS kind, COUNT(*) AS total FROM facts WHERE kind = :kind",
  row: countRow,
  columns: { kind: "id", total: "count" },
  show: ["kind", "total"],
  examples: ["telar query facts-by-kind case-opened"],
});
```

## Scenario

A **scenario** is an executable test authored in TypeScript with `telar/scenario` and compiled to `telar.scenario/1` data ([ADR 0016](../adr/0016-scenarios-are-written-in-code-and-run-as-data.md)).

A scenario pairs a compiled spec with a declarative fake [world](04-world-and-powers.md#world). It drives core inputs (opening cases, binding seats, submitting answers, injecting world events, advancing the clock, and cancelling cases), asserts exact states, phases, [debts](03-roles-seats-and-views.md#debt), and trail facts, and replays the resulting [trail](01-why-telar.md#trail) automatically at the end.

```ts
import { scenario } from "telar/scenario";
import { compile, installation, protocol, role, step, type TelarSpecV1 } from "telar/spec";

const lead = role("lead", { view: "all" });
const task = protocol("task", {
  data: {},
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("finish", { from: "open", to: "done" })],
});

const spec: TelarSpecV1 = compile(
  installation({
    name: "demo",
    roles: [lead],
    classes: [],
    root: task,
    protocols: [task],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);

export const taskCloses = scenario({
  id: "demo/task-closes",
  title: "opening a task closes it immediately",
  stories: ["story-1"],
  spec,
  world: { clockStart: "2026-01-01T00:00:00Z" },
})
  .open("$t", { protocol: task, data: {} }, { expect: { states: { $t: "done" }, phases: { $t: "closed" } } })
  .build();
```

## What this unlocks

You now hold the full engine, world, and operations model. Next, [06. Standard patterns](06-std-patterns.md) shows the reusable `telar/std` building blocks built on top of `telar/spec`.
