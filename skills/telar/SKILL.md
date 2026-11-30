---
name: telar
description: Drive a live telar trail with the telar CLI. `telar apply` installs a spec and feeds host inputs, `telar show` prints a seat's debts, cases and messages or the host's awaited checks and unseated debts, `telar read` marks a message read, `telar draft`, `telar check` and `telar answer` pay a debt, and `telar scenario replay` checks the trail. Use when you hold a trail and a seat id and must find and pay your debts, when you run the host of an installation, or when you inspect a trail by hand.
---

# Drive a live telar trail

## Words

These are [GLOSSARY.md](https://github.com/aitoroses/telar/blob/main/GLOSSARY.md) words.

- **Trail**: the append-only record of everything that happened, one SQLite file. It is the only state.
- **Spec**: the installation's roles, classes, protocols and checks. It is installed into the trail once.
- **Case**: one piece of work with one outcome. Its state follows from its protocol and the trail.
- **Seat**: a credential to answer for a role on a case, a scope or the whole installation.
- **Debt**: what a role owes now on a case, and the shape of the answer.
- **Delivery**: the fact that a message reached a seat, or was withheld from it by the send hook.

Every verb opens the trail, replays it, does one thing and exits. The engine decides every step. Read state only through `telar show`, and change it only through the verbs below. Never open the trail file in any other way.

## Host verbs

`telar apply` belongs to the installation's host. A seat never runs it.

1. Install the spec into a new trail and apply the first inputs. The inputs file is a JSON list of `telar.scenario/1` inputs that name cases and seats by their real ids.

   ```sh
   cat > open.json <<'EOF'
   [{"kind": "open", "protocol": "outcome", "data": {"head": "abc123"}}, {"kind": "bind-seat", "role": "lead", "binding": "all"}]
   EOF
   telar apply --trail new.sqlite --spec "$SPEC" open.json
   ```

   `apply` prints each entry it wrote as one JSON line. Read new ids there: `case` on `case-opened`, `seat_id` on `seat-bound`, and `id` on `message-recorded`, which is the message id. Each input is one batch. The first refusal stops the run and prints its code.

2. Apply inputs to an existing trail, without `--spec`. A world observation answers an awaited check.

   ```sh
   cat > check.json <<'EOF'
   [{"kind": "world-event", "event": {"kind": "check", "check": "ci.green", "args": {"head": "abc123"}, "ok": true}}]
   EOF
   telar apply --trail "$TRAIL" check.json
   ```

3. Show the host view, a `telar.show/1` JSON document ([schema](https://github.com/aitoroses/telar/blob/main/docs/design/telar.show.v1.schema.json)).

   ```sh
   telar show --trail "$TRAIL" --json
   ```

   - `seats`: the active seats and their roles. Read one with `TELAR_SEAT=<installation>/<seat> telar show`.
   - `awaitedChecks`: checks an open case waits on, with the `args` an observation must match.
   - `unseatedDebts`: debts no active seat owes. When the step requires a seat label, the debt carries `seatLabel: {"key", "values"}`. Bind a seat for the role (with `labels: {<key>: <one of values>}` when `seatLabel` is set), or escalate.
   - `unreadSeats`: seats with delivered messages they have not read.
   - `openReceipts` and `nextDeadline`: acks still owed, and the earliest deadline in ms since the epoch. Apply a `clock` input at or after it.
   - `endedSeats`: seats whose cases have all closed or been cancelled. Close them with `close-seat`.

## Seat verbs

Each takes the trail and your seat id.

1. Show your view.

   ```sh
   telar show --trail "$TRAIL" --seat "$SEAT" --json
   ```

   - `debts`: what you owe now, each with its `case` and `shape`. A debt with `message` is an ack on that message.
   - `cases`: the cases you may see, with `state`, `phase` and `data`. A blind seat sees only its own case and that case's parent.
   - `messages`: what was sent to you. `delivery` is `delivered`, with `text`, or `withheld`. `read` says whether you read it. `ack` is `none`, `open`, `withheld`, `met` or `exhausted`.

2. Mark each delivered message with `"read": false` as read.

   ```sh
   telar read --trail "$TRAIL" --seat "$SEAT" --message "$MESSAGE"
   ```

3. For each debt, write a draft. Add `--message <id>` for an ack debt, and `--variant <tag>` to pick a variant.

   ```sh
   telar draft --trail "$TRAIL" --seat "$SEAT" --case "$CASE" --out answer.json
   ```

   The `telar.draft/1` file holds the instructions and an `answer` skeleton. Do the work, then fill `answer`.

4. Check the draft until it prints `{"ok":true,"fields":[]}`. It writes nothing.

   ```sh
   telar check --trail "$TRAIL" answer.json
   ```

5. Submit it, then show your view again, because your debts changed.

   ```sh
   telar answer --trail "$TRAIL" answer.json
   ```

## Plugins and replay

When the spec declares a send hook, append its plugin to every verb, `show` included: `--plugin <ns> --exec <bin> [--arg <v>]...`, with one `--arg` per argument. Without it the verb fails with `PLUGIN_REQUIRED`. A `WARNING: plugin shutdown failed` line on stderr does not change the verb's result.

Check that a trail replays to the same world:

```sh
telar scenario replay "$TRAIL"
```

It prints `REPLAY_OK <trail>: <n> cases, <n> entries`, or `REPLAY_ERROR` with the reason.

Where `telar.config.ts` is, or with `TELAR_SEAT` set, `telar replay` replays the installation's own trail and prints `REPLAY_OK <installation> (<trail>): <n> cases, <n> entries`. `telar explore --depth <n> [--max-states <m>]` explores every world the installation's scenarios reach and prints one `telar.explore.v1` report per scenario, one per line. It exits 1 on a violation and 2 on bad usage or a scenario that does not pass.

## Refusals

A refusal exits 1 and prints `<CODE>: <detail>` on stderr. Field problems are the exception: `check` and `answer` print `{"ok":false,"fields":[...]}` on stdout, each with `path`, `code`, `message` and `fix`. Fix each field and check again.

| Code | Meaning | Do |
|---|---|---|
| `DEBT_NOT_OPEN` | The debt is paid, gone, or never was yours. | Show again and pay what is listed. |
| `SEND_DENIED` | The send hook refused the draft's text. | Change what the hook named and draft again. |
| `PLUGIN_REQUIRED` | The spec has a send hook and no plugin was passed. | Add `--plugin`, `--exec` and `--arg`. |
| `INVALID_DRAFT` | The draft file is not a valid `telar.draft/1`. | Draft again and edit only `answer`. |
| `INVALID_VARIANT` | `--variant` names a variant the debt does not allow. | Use one of the debt's `variants`. |
| `INVALID_SEAT`, `INVALID_CASE`, `INVALID_MESSAGE` | An id is malformed. | Copy the id from `show`. |
| `UNKNOWN_SEAT` | No seat has that id, or its installation has no trail on this machine. | Use the `TELAR_SEAT` the host gave you. |
| `UNKNOWN_MESSAGE` | The message was never sent to your seat. | Read only messages your view lists. |
| `MESSAGE_NOT_DELIVERED` | The message was withheld from your seat. | Nothing to read. Wait for a redelivery. |
| `WRONG_ROLE`, `WRONG_SEAT_LABEL`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED` | This seat cannot answer here. | Stop and tell the host. |
| `BOUND_REACHED` | The step's bound is at its limit. On `answer`, the first refusal records `bound-limit-reached` on the trail (`check` writes nothing). | If `check` returned it, submit the draft with `answer` to record the limit. Then show again: `show` drops the exhausted step and lists the step the bound opens (or `Hold`/`Abort` for the `onLimit` role). |
| `CASE_NOT_OPEN`, `UNSATISFIED_NEED`, `OPEN_CHILDREN_REMAIN`, `UNAUTHORIZED_CLASS` | The step cannot be taken now. | Show again. The debt is no longer listed. |
| `INVALID_INPUT`, `INVALID_SPEC`, `TRAIL_EXISTS` | `apply` got a bad inputs file or spec, or `--spec` on a trail that has one. | Fix the file, or drop `--spec`. |
| `READ_ERROR`, `WRITE_ERROR`, `TRAIL_ERROR`, `REPLAY_ERROR`, `INTERNAL` | A file or the trail cannot be read or written. | Stop and report the full line. |

Any other code comes from the engine and names a wrong host input or spec. Report the full line.
