# Work as a seat

Inspect a [seat](../learn/03-roles-seats-and-views.md#seat)'s open [debts](../learn/03-roles-seats-and-views.md#debt) and [messages](../learn/03-roles-seats-and-views.md#message), mark a message read, draft an [answer](../learn/02-protocols-and-needs.md#answer), validate it, and submit it.

## 1. Set `TELAR_SEAT` and inspect your view

Export the seat identifier the host assigned you and run [`telar show`](../reference/cli.md#telar-show).

```sh
export TELAR_SEAT="demo/s-000001"
telar show
```

[`telar show`](../reference/cli.md#telar-show) prints a compact text summary of your open [debts](../learn/03-roles-seats-and-views.md#debt) (with brief fields, sections, and answer commands), optional steps, and unread [messages](../learn/03-roles-seats-and-views.md#message). Pass `--full` to include guides, untruncated values, and visible [cases](../learn/01-why-telar.md#case) under your [view](../learn/03-roles-seats-and-views.md#view), or `--json` for the `telar.show/2` JSON document (`debts`, `optionalSteps`, `unread`, and `digest`; see [`telar show`](../reference/cli.md#telar-show) and the [`telar.show/2` schema](../design/telar.show.v2.schema.json)).

## 2. Mark delivered messages read

For every message listed under `unread` (in text or in `telar show --json`), run [`telar read`](../reference/cli.md#telar-read).

```sh
MESSAGE="f-000002"
telar read "$MESSAGE"
```

```text
READ_RECORDED c-000001 s-000001 f-000002 (1 entries)
```

[`telar read`](../reference/cli.md#telar-read) records the read on the [trail](../learn/01-why-telar.md#trail) and prints `READ_RECORDED` (the message text is already in [`telar show`](../reference/cli.md#telar-show)). That read also satisfies a `read` [acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

## 3. Print a draft for an open debt

Set `TARGET` to the case id for a state debt, or to the message id (for example `f-000002`) for a message acknowledgment debt. Use that same `TARGET` for drafting, checking, and submitting.

```sh
TARGET="c-000001"
telar answer "$TARGET" > answer.json
```

Edit `answer.json` to fill the draft's top-level `"answer"` JSON object using the field instructions in the file.

## 4. Check the draft with `--dry-run`

Validate `answer.json` without writing to the trail. `--dry-run` checks the [contract](../learn/02-protocols-and-needs.md#contract) and runs any declared [send hook](../learn/03-roles-seats-and-views.md#send-hook).

```sh
telar answer "$TARGET" answer.json --dry-run
```

Fix every reported field problem until stdout prints:

```json
{"ok":true,"fields":[]}
```

## 5. Submit and inspect updated debts

Submit the checked file, then run [`telar show`](../reference/cli.md#telar-show) again to see any new debts or messages.

```sh
telar answer "$TARGET" answer.json
telar show
```

## Complete result

Replace `TELAR_SEAT`, `MESSAGE`, and `TARGET` with ids from [`telar show`](../reference/cli.md#telar-show) (set `TARGET` to the message id for an acknowledgment debt):

```sh
export TELAR_SEAT="demo/s-000001"
MESSAGE="f-000002"
TARGET="c-000001"

telar show
telar read "$MESSAGE"
telar answer "$TARGET" > answer.json
"${EDITOR:-vi}" answer.json
telar answer "$TARGET" answer.json --dry-run
telar answer "$TARGET" answer.json
telar show
```
