# Drive telar

Inspect what is moving, waiting, or stuck on a live [instance](../learn/05-versions-and-queries.md#instance), follow changes with `--watch`, and enable dynamic tab completion for [cases](../learn/01-why-telar.md#case), [views](../learn/03-roles-seats-and-views.md#view), and fields.

## 1. Enable shell completion

Generate the dynamic completion hook for your shell with [`telar completion`](../reference/cli.md#telar-completion):

```sh
# zsh (~/.zshrc)
source <(telar completion zsh)

# bash (~/.bashrc)
source <(telar completion bash)

# fish (~/.config/fish/completions/telar.fish)
telar completion fish | source
```

Tab completion resolves live case ids with their titles, declared view names and arguments, comma-separated `--fields`, roles, seats, protocols, states, and registered instances directly from your shell.

## 2. Check what needs attention

Run bare `telar` or [`telar status`](../reference/cli.md#telar-status) to see instance health and every open [case](../learn/01-why-telar.md#case) grouped into `your turn`, `stuck`, `running`, and `waiting`:

```sh
telar status
```

Pass `--watch` to redraw live whenever the [trail](../learn/01-why-telar.md#trail) or local host state changes, or `--watch --json` to stream one NDJSON document per change:

```sh
telar status --watch
telar status --watch --json
```

## 3. List and filter cases

Use [`telar cases`](../reference/cli.md#telar-cases) to browse open cases as a tree, filter by protocol, state, or owner, or watch the list live:

```sh
telar cases
telar cases --match release --all
telar cases --fields case,state,title --watch --json
```

## 4. Inspect and watch one case

Describe one case by id or title words with [`telar case`](../reference/cli.md#telar-case). On a hyperlink-capable TTY, recorded check links render as clickable OSC 8 labels (`TELAR_HYPERLINKS=0` disables them; pipes always print full raw URLs):

```sh
telar case c-000001
telar case c-000001 --story
telar case c-000001 --data
```

Add `--watch` to follow the case until it closes or cancels, exiting `0` once it ends:

```sh
telar case c-000001 --watch
```

## 5. Run declared views and stream seat changes

List and run installation-declared views with [`telar query`](../reference/cli.md#telar-query):

```sh
telar query
telar query decisions c-000001
```

For a [seat](../learn/03-roles-seats-and-views.md#seat) or runner script, [`telar show`](../reference/cli.md#telar-show) `--watch --json` emits one NDJSON line each time the seat's `digest` (owed [debts](../learn/03-roles-seats-and-views.md#debt) or unread [messages](../learn/03-roles-seats-and-views.md#message)) changes:

```sh
TELAR_SEAT="demo/s-000001" telar show --watch --json
```

## Complete result

```sh
source <(telar completion zsh)
telar status
telar cases --limit 20
telar case c-000001 --watch
telar query
```
