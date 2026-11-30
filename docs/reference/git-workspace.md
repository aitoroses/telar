# Git workspaces

`gitWorkspace` from `telar/std` gives each seat its own Git worktree of one or more repos. telar's engine and CLI know no Git: an installation calls this helper from its own pieces, usually a runner, inside directories the host granted. It is written on `powers.process` like any installation code ([packages/telar/src/std/git-workspace.ts](../../packages/telar/src/std/git-workspace.ts)). A workspace belongs to a seat and its installation, not to telar ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §7–8).

## Shape

```ts
interface GitRepo { readonly id: string; readonly url: string; readonly base: string }
interface GitWorkspaceRoots { readonly repos: string; readonly workspaces: string }   // absolute, inside granted roots
interface PreparedWorkspace {
  readonly dir: string;                                                    // <workspaces>/<seat>
  readonly repos: readonly { readonly id: string; readonly dir: string; readonly branch: string }[];
}

function gitWorkspace(powers: WorldPowers, roots: GitWorkspaceRoots): {
  prepare(input: { seat: string; branch: string; repos: readonly GitRepo[] }): PreparedWorkspace;
  remove(input: { seat: string; repos: readonly string[] }): void;
};
```

The caller names the seat, the branch and each repo. `base` is the remote branch a new worktree starts from.

## On disk

| Path | Holds |
|---|---|
| `<repos>/<id>.git` | one bare repo per id, shared by every seat |
| `<workspaces>/<seat>/<id>` | the seat's worktree of that repo, on `branch` |

The bare repo is made with `git init --bare` and `remote.origin.fetch = +refs/heads/*:refs/remotes/origin/*`, not `git clone --bare`, because `clone --bare` copies every remote branch into `refs/heads/*`, where those copies go stale and collide with the seats' branches. It is never a mirror. Every `git` call runs with `cwd` set to a path under `roots`, never `git -C`, so the host's working-directory containment holds for all of them.

## `prepare`

For each repo, in order, and safe to call again after any crash:

1. Creates or reuses `<id>.git`, and sets its `origin` URL.
2. Fetches `origin` with `--prune`, under the repo's lock.
3. Keeps the seat's worktree if it exists, so uncommitted work survives a second call. Otherwise it attaches `branch` if the branch exists, or creates `branch` from `origin/<base>`.

## The lock

The lock is the ref `refs/telar-workspace/lock` in the bare repo. It points at a blob holding `{seat, at}`, and is created with an empty old value, which git makes atomic. Only the holder's blob deletes it.

- **`WORKSPACE_BUSY` means "call again on the next pass".** Another seat is fetching the same repo. A runner should let the host retry its wake, and must not end the seat.
- A lock older than 10 minutes (`GIT_WORKSPACE_LOCK_STALE_MS`) is taken as left by a crash, and is broken. A fetch that runs longer than that can lose its lock to another seat; git's own per-ref locks keep the repo consistent.
- An agent's own `git fetch` inside its worktree takes no lock. git's per-ref locks cover it too.

## `remove`

Removes the seat's worktree of each repo with `git worktree remove --force`. The branch stays, so committed work is never lost. Uncommitted work is lost: a workspace holds temporary work, and what must last goes to a commit, a PR or a URL. A repo or worktree that does not exist is skipped. The empty `<workspaces>/<seat>/` directory stays, and `prepare` reuses it.

## Refusals

| Code | When |
|---|---|
| `INVALID_SEGMENT` | `seat` or a repo `id` is not `[A-Za-z0-9._-]+`, starts with `-`, or is `.` or `..`. Checked before any `git` call |
| `INVALID_REF` | `url`, `branch` or `base` is empty or starts with `-`, checked before any `git` call; or `branch` or `base` fails `git check-ref-format --branch` |
| `WORKSPACE_BUSY` | the repo's lock is held by a fetch younger than 10 minutes |
| `GIT_COMMAND_FAILED` | a `git` call failed; the message holds its exit code and stderr |

Each is a `GitWorkspaceError` with that `code`.

## Grant

`GIT_WORKSPACE_GRANT` lists one `{ executable: "git", argsPrefix: [<subcommand>] }` per subcommand the helper runs: `init`, `config`, `fetch`, `hash-object`, `update-ref`, `cat-file`, `worktree`, `rev-parse` and `check-ref-format`. Spread it into `roster.grants[<namespace>].process` for the namespace of the piece that calls the helper.
