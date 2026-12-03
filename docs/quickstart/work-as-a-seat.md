# Work as a seat

Inspect a [seat](../learn/03-roles-seats-and-views.md#seat)'s open [debts](../learn/03-roles-seats-and-views.md#debt) and [messages](../learn/03-roles-seats-and-views.md#message), mark a message read, draft an [answer](../learn/02-protocols-and-needs.md#answer), validate it, and submit it.

## 1. Set `TELAR_SEAT` and inspect your view

Export the seat identifier the host assigned you and run `telar show`.

```sh
export TELAR_SEAT=<name>/<seat>
telar show
```

`telar show` prints a `telar.show/1` JSON document listing your `debts`, the [cases](../learn/01-why-telar.md#case) visible under your [view](../learn/03-roles-seats-and-views.md#view), and your `messages`.

## 2. Mark delivered messages read

For every delivered message with `"read": false`, run `telar read`.

```sh
telar read <message>
```

`telar read` prints the rendered message and records the read on the [trail](../learn/01-why-telar.md#trail). That read also satisfies a `read` [acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

## 3. Print a draft for an open debt

Print the `telar.draft/1` document for the case you owe an answer on. For a message acknowledgment debt, pass `<message>` instead of `<case>`.

```sh
telar answer <case> > answer.json
```

Fill the `answer` object in `answer.json` using the field instructions in the draft.

## 4. Check the draft with `--dry-run`

Validate `answer.json` without writing to the trail. `--dry-run` checks the [contract](../learn/02-protocols-and-needs.md#contract) and runs any declared [send hook](../learn/03-roles-seats-and-views.md#send-hook).

```sh
telar answer <case> answer.json --dry-run
```

Fix every reported field problem until stdout prints:

```json
{"ok":true,"fields":[]}
```

## 5. Submit and inspect updated debts

Submit the checked file, then run `telar show` again to see any new debts or messages.

```sh
telar answer <case> answer.json
telar show
```

## Complete result

```sh
export TELAR_SEAT=<name>/<seat>
telar show
telar read <message>
telar answer <case> > answer.json
telar answer <case> answer.json --dry-run
telar answer <case> answer.json
telar show
```
