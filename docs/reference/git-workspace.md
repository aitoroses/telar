# Git workspaces

[`gitWorkspace`](#gitworkspace) from `telar/std` gives each [seat](../learn/03-roles-seats-and-views.md#seat) its own [Git workspace](../learn/06-std-patterns.md#git-workspace) worktree of one or more repos inside [granted roots](../learn/05-versions-and-queries.md#granted-root) over `powers.process` and `powers.files` ([packages/telar/src/std/git-workspace.ts](../../packages/telar/src/std/git-workspace.ts), [ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §7–8). For a walkthrough, see [Give a seat a Git workspace](../guides/give-a-seat-a-git-workspace.md).

## Shape

```ts
import type { WorldPowers } from "telar/spec";
interface GitRepo { readonly id: string; readonly url: string; readonly base: string }
interface GitWorkspaceRoots { readonly repos: string; readonly workspaces: string }   // absolute, inside granted roots
interface PreparedWorkspace {
  readonly dir: string;                                                    // <workspaces>/<seat>
  readonly repos: readonly { readonly id: string; readonly dir: string; readonly branch: string }[];
  readonly notes: readonly string[];                                       // one sentence per repair, [] on a clean pass
}

declare function gitWorkspace(powers: WorldPowers, roots: GitWorkspaceRoots): {
  prepare(input: { seat: string; branch: string; repos: readonly GitRepo[] }): PreparedWorkspace;
  remove(input: { seat: string; repos: readonly string[]; branch?: string }): void;
};
```

The caller names the seat, the branch and each repo. `base` is the remote branch a new worktree starts from.

## On disk

| Path | Holds |
|---|---|
| `<repos>/<id>.git` | one bare repo per id, shared by every seat |
| `<workspaces>/<seat>/<id>` | the seat's worktree of that repo, on `branch`. It only ever receives a complete worktree |
| `<workspaces>/<seat>/+adding-<id>` | where `prepare` adds a new worktree before moving it to `<id>`. A killed add leaves its leftovers here |
| `<workspaces>/<seat>/<id>+orphan-<UTC>` | a directory that sat at `<id>` with no worktree entry, moved aside with its files intact. `prepare` never deletes it |
| `<workspaces>/<seat>/+adding-<id>+orphan-<UTC>` | a directory left at `+adding-<id>` with no worktree entry, moved aside the same way |

`<UTC>` is the time of the move, such as `20261206T101500Z`. When that name is taken, `prepare` appends `-1`, `-2` and so on until the name is free, so it never moves one directory into another. Every one of these names holds `+`, which no `seat` or repo `id` may contain, so under any case folding no seat's or repo's directory can have one of these names.

The bare repo is made with `git init --bare` and `remote.origin.fetch = +refs/heads/*:refs/remotes/origin/*`, not `git clone --bare`, because `clone --bare` copies every remote branch into `refs/heads/*`, where those copies go stale and collide with the seats' branches. It is never a mirror. Every `git` call runs with `cwd` set to a path under `roots`, never `git -C`, so the host's working-directory containment holds for all of them.

## prepare

Before running any `git`, `test`, or `mv` command, `prepare` resolves `roots.workspaces` against a granted writable root in `powers.roots` (refusing `config`, `artifacts`, or ungranted paths) and calls `powers.files.checkWritable(rootKey, seatRel)` to verify write authority from grant metadata and run a non-mutating, no-follow containment check across every existing prefix component.

For each repo, in order, and safe to call again after any crash:

1. Creates or reuses `<id>.git`, and sets its `origin` URL.
2. Fetches `origin` with `--prune`, under the repo's lock.
3. Keeps the seat's worktree at `<id>` if git lists one there, so uncommitted work survives a second call. If that worktree is locked, for example `initializing` by an add that was killed, it unlocks it and keeps it. If its directory is gone, git forgets it after the unlock and `prepare` goes on to step 4. If it is on another branch or a detached HEAD, it refuses with `GIT_COMMAND_FAILED` naming both and leaves it in place.
4. Otherwise it clears `+adding-<id>`: it unlocks and removes a worktree git lists there, and moves a directory still there aside with `mv` to `+adding-<id>+orphan-<UTC>`.
5. Moves a directory at `<id>` that git does not list aside with `mv` to `<id>+orphan-<UTC>`.
6. Records the seat's assigned branch in bare-repo config under `telar-workspace.<seat>:<path>.branch` (scoped by repo, seat, and exact resolved worktree path), adds the worktree at `+adding-<id>` (attaching `branch` if it exists or creating it from `origin/<base>`), then moves it to `<id>` with `git worktree move`.

A kill during step 6 leaves only `+adding-<id>`, which steps 4 and 5 repair on the next call. `prepare` never deletes a directory at `<id>`. It returns one sentence in `notes` for each unlock and each move aside, so the caller can log them.

## The lock

The lock is the ref `refs/telar-workspace/lock` in the bare repo. It points at a blob holding `{seat, at}`, and is created with an empty old value, which git makes atomic. Only the holder's blob deletes it.

- **`WORKSPACE_BUSY` means "call again on the next pass".** Another seat is fetching the same repo. A runner should let the host retry its wake, and must not end the seat.
- A lock older than 10 minutes (`GIT_WORKSPACE_LOCK_STALE_MS`) is taken as left by a crash, and is broken. A fetch that runs longer than that can lose its lock to another seat; git's own per-ref locks keep the repo consistent.
- An agent's own `git fetch` inside its worktree takes no lock. git's per-ref locks cover it too.

## remove

Validates inputs, resolves the same normalized granted writable root and relative prefix as `prepare`, and runs `powers.files.checkWritable(rootKey, seatRel)` before any `git` call. Before mutating any repo or workspace, reads `telar-workspace.<seat>:<path>.branch` across existing repos and refuses with `INVALID_REF` if a caller supplies a conflicting explicit `input.branch` (recorded ownership wins). For each existing repo, matches only the exact resolved `<workspaces>/<seat>/<id>` and `<workspaces>/<seat>/+adding-<id>` worktree paths from `git worktree list --porcelain -z`, unlocks and removes them (even locked or dirty) with `git worktree remove --force --force`, prunes, deletes only the seat's assigned branch (persisted `telar-workspace.<seat>:<path>.branch`, falling back to `input.branch` only when no ownership record exists) via `git branch -D` when not checked out in another worktree, and unsets `telar-workspace.<seat>:<path>.branch`. Finally removes the whole `<workspaces>/<seat>` directory through `powers.files.removeDir` (handle-relative, no-follow containment anchored component by component). Uncommitted work and workspace-local files are removed; a repo or worktree that does not exist is skipped.

## Refusals

| Code | When |
|---|---|
| `INVALID_SEGMENT` | `seat` or a repo `id` is not `[A-Za-z0-9._-]+`, starts with `-`, or is `.` or `..`. Checked before any `git` call |
| `INVALID_REF` | `url`, `branch` or `base` is empty or starts with `-`, checked before any `git` call; `branch` or `base` fails `git check-ref-format --branch`; or `remove` receives an explicit `branch` that conflicts with recorded `telar-workspace.<seat>:<path>.branch` ownership |
| `WORKSPACE_BUSY` | the repo's lock is held by a fetch younger than 10 minutes |
| `GIT_COMMAND_FAILED` | a `git` call failed; the message holds its exit code and stderr |

Each is a `GitWorkspaceError` with that `code`.

## Grant

See [`GIT_WORKSPACE_GRANT`](#git_workspace_grant) for the process grants required by [`gitWorkspace`](#gitworkspace), and declare `capabilities: ["process", "files"]` with `roster.grants[<namespace>].files` granting the workspaces root `"read-write"`.

## API entries

### `GIT_WORKSPACE_GRANT`
```ts
import { GIT_WORKSPACE_GRANT } from "telar/std"; import type { ProcessGrantDecl } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GIT_WORKSPACE_GRANT, readonly ProcessGrantDecl[]> = true;
```
Process grant entries required by [`gitWorkspace`](#gitworkspace): one `{ executable: "git", argsPrefix: [<subcommand>] }` for each `git` subcommand (`init`, `config`, `fetch`, `hash-object`, `update-ref`, `cat-file`, `worktree`, `rev-parse`, and `check-ref-format`), `{ executable: "git", argsPrefix: ["branch", "-D"] }` for deleting the seat's assigned branch in `remove`, and `{ executable: "test", argsPrefix: ["-e"] }` and `{ executable: "mv", argsPrefix: ["--"] }` for moving a leftover directory aside to a free name in `prepare`. Spread it into `roster.grants[<namespace>].process` and grant `"read-write"` files access to the workspaces root in `roster.grants[<namespace>].files`. See [Git workspace](../learn/06-std-patterns.md#git-workspace) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `GIT_WORKSPACE_LOCK_REF`
```ts
import { GIT_WORKSPACE_LOCK_REF } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GIT_WORKSPACE_LOCK_REF, "refs/telar-workspace/lock"> = true;
```
Bare-repository ref name (`"refs/telar-workspace/lock"`) used for atomic per-repo fetch locking. See [Git workspace](../learn/06-std-patterns.md#git-workspace).

### `GIT_WORKSPACE_LOCK_STALE_MS`
```ts
import { GIT_WORKSPACE_LOCK_STALE_MS } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GIT_WORKSPACE_LOCK_STALE_MS, number> = true;
```
Staleness threshold (`600000`, 10 minutes) after which a held fetch lock is broken as orphaned. See [Git workspace](../learn/06-std-patterns.md#git-workspace).

### `GitWorkspaceError`
```ts
import { GitWorkspaceError, type GitWorkspaceErrorCode } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof GitWorkspaceError>, [code: GitWorkspaceErrorCode, message: string]>, Eq<Flat<GitWorkspaceError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: GitWorkspaceErrorCode }>>] = [true, true];
```
Typed refusal (`name: "GitWorkspaceError"`) thrown by [`gitWorkspace`](#gitworkspace) with a [`GitWorkspaceErrorCode`](#gitworkspaceerrorcode) and detail message. See [Git workspace](../learn/06-std-patterns.md#git-workspace).

### `gitWorkspace`
```ts
import { gitWorkspace, type GitWorkspace, type GitWorkspaceRoots } from "telar/std"; import type { WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof gitWorkspace, (powers: WorldPowers, roots: GitWorkspaceRoots) => GitWorkspace> = true;
```
Creates a workspace helper (`prepare`, `remove`) backed by `powers.process` and `powers.files` inside `roots`; throws [`GitWorkspaceError`](#gitworkspaceerror) on invalid segments/refs, `WORKSPACE_BUSY`, or failed `git` calls, and `PowerError` (`GRANT_REFUSED`) on ungranted, read-only, or symlinked workspace prefixes. See [Git workspace](../learn/06-std-patterns.md#git-workspace) and [Granted root](../learn/05-versions-and-queries.md#granted-root).

### `GitRepo`
```ts
import type { GitRepo } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GitRepo, { readonly id: string; readonly url: string; readonly base: string }> = true;
```
Repository specification passed to `prepare` (`id` bare-repo segment, `origin` `url`, and `base` remote branch). See [Git workspace](../learn/06-std-patterns.md#git-workspace).

### `GitWorkspaceErrorCode`
```ts
import type { GitWorkspaceErrorCode } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GitWorkspaceErrorCode, "INVALID_SEGMENT" | "INVALID_REF" | "WORKSPACE_BUSY" | "GIT_COMMAND_FAILED"> = true;
```
Union of refusal codes carried by [`GitWorkspaceError`](#gitworkspaceerror). See [Git workspace](../learn/06-std-patterns.md#git-workspace).

### `GitWorkspaceRoots`
```ts
import type { GitWorkspaceRoots } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GitWorkspaceRoots, { readonly repos: string; readonly workspaces: string }> = true;
```
Absolute `repos` and `workspaces` root directories inside `powers.roots` passed to [`gitWorkspace`](#gitworkspace). See [Granted root](../learn/05-versions-and-queries.md#granted-root) and [Git workspace](../learn/06-std-patterns.md#git-workspace).

### `PreparedWorkspace`
```ts
import type { PreparedWorkspace } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<PreparedWorkspace, { readonly dir: string; readonly repos: readonly { readonly id: string; readonly dir: string; readonly branch: string }[]; readonly notes: readonly string[] }> = true;
```
Return shape of `prepare`, giving the seat directory (`<workspaces>/<seat>`), each prepared repo's `id`, `dir`, and `branch`, and `notes`, one sentence per repair ([prepare](#prepare)). See [Git workspace](../learn/06-std-patterns.md#git-workspace).
