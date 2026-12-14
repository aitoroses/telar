# ADR 0051: telar is generic: the boundary with installations and the Home Repo

## Status

Accepted. The User, 2026-11-30 (W71, UX v3 items A to K, with the architect's notes N1 to N3). Amends [ADR 0012](0012-std-is-user-land-and-that-is-checked.md), [ADR 0037](0037-telar-loads-and-runs-installations.md), [ADR 0042](0042-a-team-writes-telar-config-ts-and-telar-locks-and-homes-the-installation.md) §1, §2, §3, §5 and §6, [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and [ADR 0046](0046-seat-runners-are-world.md). Revises W70 (references, not blobs) by item H. Amends decision 77 of the User's design record. Amended 2026-12-14 by [ADR 0089](0089-the-operator-provisions-conversation-keys-and-the-host-authenticates-each-connection.md).

Decided, not yet built. Each part is built by its own W71 order, which cites this ADR.

## Context

telar still carries words and duties that belong to one installation or one person. Its home holds `workspaces/<case>/` (decision 77), so telar manages folders that only a Git-based installation needs. ADR 0042 calls the configuration's checkout a team's repository, while in practice it is one person's repository of context. A seat finds its instance only through `TELAR_SEAT` or the working directory, so a command run from a code worktree cannot find its seat. The installation is two committed files (`installation.mjs` and `installation.d.mts`) built by the installation's own Node scripts, and the format that telar loads is not written down. The home mixes what must survive (the trail) with what telar can rebuild (logs, runner state).

## Decision

### 1. telar is generic

telar's core, which is Rust, knows no Git, bb, project, repo or kind of role. telar never writes or requires an `AGENTS.md`. Git helpers live in TypeScript std as user land (§8). A seat learns that it is a seat, and what it owes, from its wake and its brief, never from a file.

- **telar** is one binary per user: the CLI, the SDK (`telar` and `telar/std` in TypeScript), QuickJS and `telar build`. An end user needs no Node. The npm package serves installation authors only.
- **Rust keeps** replay, the engine, the trail, the std validators and evaluators, the declarative ref schemas, and the host powers with their grants. Everything else is TypeScript.
- **An installation** (guild is one) owns its tools, its roles and its worktrees.
- **The Home Repo** is personal. It holds `telar.config.ts` and `telar.lock` beside the person's own context (instructions, docs, glossaries, skills, a project map). The CLI does not need it as its working directory.

### 2. The disk follows durability

| Home | Path | Holds | If deleted |
|---|---|---|---|
| config | `~/.config/telar/` | `context.json` (the active instance) and `<inst>/host.json`. `host.json` holds only `configDir` | the person sets it again |
| share (durable) | `~/.local/share/telar/<inst>/` | `trail.sqlite`, which also holds the adopted bundle hash and the live rules and conventions; and `artifacts/<case>/` | lost |
| state (regenerable) | `~/.local/state/telar/<inst>/` | `host.lock`, `host.log`, `seats/`, `told/`, and the roots granted to the installation and its runners | rebuilt from the trail and the world |
| cache | `~/.cache/telar/installations/` | `<sha256>.telar.json`, each bundle by its hash | downloaded again |

State is regenerable. Deleting it while no host runs loses no fact and leaves no runner thread without its seat. Anything that fails this test belongs in the trail.

`artifacts/<case>/` is a place, not a guarantee (N3). telar never reads it, never deletes it with its case, and puts it on the trail only as a `path` ref.

### 3. A command finds its instance and seat from any directory

In this order (N1 drops the workspace-path rule, because runner identity already covers it):

1. `TELAR_SEAT`;
2. the identity a runner declared (§6), looked up against `(instance, seat)`;
3. `telar.config.ts`, found by walking up from the working directory;
4. the active instance, set by `telar use`.

Amended 2026-12-06: instance resolution gains a fifth step, the only registered instance, and a read-only `--all` fallback for `status`, `query` and `check`. The rule, including when the fallback applies, has its one home in [Instance resolution](../reference/cli.md#instance-resolution).

### 4. The verbs

| Who | Verbs |
|---|---|
| Anyone | `telar use`, `telar context` |
| Operator | `init`, `update`, `check`, `host [--once]`, `status` (the host view), `query <name> [args]` |
| Seat | `show` (always the seat view), `read`, `answer [--dry-run]`. A person without a seat gets the manual seat that owes on that case, or passes `--seat` |
| Author | `build`, `test`, `replay`, `explore` |

`telar host` takes an exclusive `host.lock`. Before each pass it reloads `telar.config.ts` and `telar.lock` when they changed on disk and auto-adopts compatible `(cases, roster, rules)` changes onto the trail, refusing incompatible changes with a named error and fix (amended 2026-12-01, D2; `telar adopt` is removed). One pass runs the clock, `initialCases`, sources, checks, actions, seating by roster, waking and polling runners, closing seats, and recording `lastPassAt` under state. `show` and `status` read `trail.sqlite` read-only, so the host does no work for them; `status` reports `hostRunning`, `lastPassAt`, and a hint pointing to `telar host` when stopped with waiting work. How the host runs (terminal, launchd, systemd, cron) stays outside telar.

### 5. The installation is one self-contained bundle

`telar build` writes `<name>.telar.json`:

```json
{ "format": "telar.bundle/1", "name": "guild", "telarVersion": "<the telar that built it>", "module": "<ES module text>", "types": "<.d.mts text>" }
```

- `telar.config.ts` imports it with a normal import: `"./path"`, `"https://…"` or `"github:owner/repo@vX"`.
- `telar init` and `telar update` download it, write `telar.lock` and unpack its `types` into `.telar/` for the editor.
- `telar check` verifies the types, `telarVersion` and the lock. It never rewrites the lock.
- telar builds the bundle, in two steps (the architect, 2026-11-30; W48 settled; the types per P1, the architect, User-accepted, 2026-11-30). The npm package `telar`, which installation authors already use, ships `telar-module`, the step that makes `module.mjs`: rolldown, in Node, with the telar SDK external. The author supplies `types.d.mts`, because a generic `.d.ts` bundler inlines the types of the libraries an installation uses (guild's Effect Schemas) into declarations that do not type-check. `telar build` then packs and verifies both into the bundle: the module declares the bundle's name and imports only the telar SDK, and the types import only the SDK and type-check against it. The binary embeds no bundler, so an end user needs no Node. Types rendered from the configuration schema (P2), and a bundler in the binary, may come later behind the same format.
- telar and its installations are public, released with release-please and GitHub artifact attestations. A green merge to telar's main releases telar ([ADR 0060](0060-a-green-merge-to-main-releases-telar.md), amending W39).

### 6. A runner declares its identity

`RunnerReport` gains `identity: { env, value }`. It names the environment variable a command inside the runner's thread can read, and its value for this seat. The host indexes it against `(instance, seat)`. For example, guild's bb runner reports `{ env: "BB_THREAD_ID", value: <thread id> }`. A runner may still pass `TELAR_SEAT` to its thread, which wins (§3).

### 7. Roots granted to the installation

telar implements no Git and no workspace. `contained_cwd` allows the `process` and `files` powers inside the roots granted under `state/<inst>/` and inside `configDir`. The `read` power stays as [ADR 0050](0050-extensions-read-the-engine-through-their-principals-view.md) defines it. A workspace belongs to a seat and is owned by the installation. It is no longer `workspaces/<case>/` held by telar (decision 77, amended). `artifacts/<case>/` sits under share (§2), and telar grants no power there now: a runner hands the path to its agent as data (`powers.roots`), and a `files` power under it comes only when a piece needs one (N5, deferred). A process runs only inside the state roots and `configDir`.

### 8. `telar/std` ships `gitWorkspace` in TypeScript

`gitWorkspace` is a std helper an installation calls under its own process grant. It keeps a bare repository per repo (never a mirror), runs `git fetch` under a per-repo lock, and serves several repos per workspace. The engine and the host never call it. It is user land, as ADR 0012 requires of std.

### 9. Live rules

The live rules and conventions sit outside `cases_hash`, and telar injects them into `SeatBrief`. Adopting a change to them records a `rules-adopted` fact that holds their hash (N2), so the trail shows which rules a seat worked under. The rules themselves stay out of `cases_hash`.

### 10. References are claims (W70, revised by H)

The trail stores no files. A ref is a claim ("I left it here"), not a guarantee. telar validates its shape only. It never checks that the thing exists, never stores its content and never reads it. When something must exist, a check or an observer asks the world, and its evidence goes to the trail.

- The std ref kinds are `url`, `commit`, `pr`, `case`, `fact` and `path`. A `path` is free text with an optional `where`. It is not portable, and its author chooses whether a shared trail shows it.
- An installation declares its own kinds with `defineRef({ id: "<ns>/ref/<name>/<v>", fields })`, which compiles to a declarative schema, so replay runs no JS.
- Evidence `refs` and any answer field that takes refs accept the installation's union (`RefsFor<I>`). `telar check` refuses a wrong ref. Rendering a ref is optional TypeScript outside replay.

## Consequences

- Each W71 order deletes what its part replaces, in the same PR: the workspace-path seat rule never lands; `installation.mjs` and `installation.d.mts` stop being committed in the installation's repository, and so does the installation's own module build (in guild: `build-installation.{sh,ts}`), while the author's types step stays (in guild: `render-declarations.ts`); `telar show <query>` becomes `telar query`; `workspaces/<case>/` leaves telar's home.
- `seats/<seat>.json` holds each seat's runner ref only in state today. §2 requires the trail to hold it before state counts as regenerable.
- Every Git and GitHub piece in std is TypeScript std on the `process` and `network` powers, beside `gitWorkspace` (the architect, 2026-11-30, N6). The Rust effects `gitPush`, `githubChecks`, `githubMerge` and the `github-checks` observer move to TypeScript std. The TypeScript actions `gitFetch` and `gitGrepCount` (#250) are already there. None goes to guild. The git push grant becomes a process grant with `argsPrefix`. Each piece is deleted from Rust in the PR that ports it.
- ADR 0042's blobs (`data` holds `trail.sqlite` and the blobs) are gone. Nothing replaces them but refs.

## Amended

2026-12-14, [ADR 0089](0089-the-operator-provisions-conversation-keys-and-the-host-authenticates-each-connection.md): conversation keys live outside the home and the repository, in directories the operator provisions, and a seat context grants no operator authority.
