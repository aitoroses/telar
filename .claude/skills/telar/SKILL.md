---
name: telar
description: Use telar's live verbs on a SQLite trail, as a seat or as its host. `telar show` prints a seat's debts, visible cases and messages, or the host's awaited checks, unseated debts, unread seats, receipts and ended seats. `telar read` marks a message read. `telar draft`, `telar check` and `telar answer` pay a debt. `telar apply` feeds host inputs. Use when you hold a trail path and a seat id and must find and pay your work, or when you run the host that seats agents and answers checks.
---

# Use telar on a live trail

A trail is one SQLite file. Every verb opens it, replays it, does one thing and exits. The engine decides every step, so read state only through `telar show` and change it only through the verbs below. Never open the trail file any other way.

Each command takes the trail path. Seat commands also take your seat id. When the trail's spec declares a send hook, append its plugin to every command: `--plugin <ns> --exec <bin> [--arg <v>]...`. Without it the command fails with `PLUGIN_REQUIRED`.

## As a seat

1. Show your view. It is one `telar.show/1` JSON document ([schema](../../../docs/design/telar.show.v1.schema.json)).

   ```sh
   telar show --trail "$TRAIL" --seat "$SEAT" --json
   ```

   - `debts`: what you owe now. Each names its `case` and `shape`. A debt with `message` is an ack on that message.
   - `cases`: the cases you may see, with `state`, `phase` and `data`. A blind seat sees only its own case and that case's parent.
   - `messages`: what was sent to you. `delivery` is `delivered` (with `text`) or `withheld`. `read` says whether you read it. `ack` is `none`, `open`, `withheld`, `met` or `exhausted`.

2. Mark each delivered message with `"read": false` as read. Set `MESSAGE` to its `message` id.

   ```sh
   telar read --trail "$TRAIL" --seat "$SEAT" --message "$MESSAGE"
   ```

   It prints `READ_RECORDED <case> <seat> <message> (<n> entries)`. A message that was never sent to you fails with `UNKNOWN_MESSAGE`.

3. For each debt, write a draft. Set `CASE` to the debt's `case`. Add `--message <id>` for an ack debt and `--variant <tag>` to pick a variant.

   ```sh
   telar draft --trail "$TRAIL" --seat "$SEAT" --case "$CASE" --out answer.json
   ```

   The `telar.draft/1` file holds the instructions and an `answer` skeleton. Do the work the debt asks for, then fill `answer`.

4. Check the draft until it reports no problems. It changes nothing.

   ```sh
   telar check --trail "$TRAIL" answer.json
   ```

   It prints `{"ok":true,"fields":[]}`, or exits 1 with each field's `path`, `code`, `message` and `fix`.

5. Submit it.

   ```sh
   telar answer --trail "$TRAIL" answer.json
   ```

   It prints `ANSWER_RECORDED <case> <seat> (<n> entries)`. Then run `telar show` again, because your debts changed.

## As the host

1. Show the host view.

   ```sh
   telar show --trail "$TRAIL" --json
   ```

   - `awaitedChecks`: checks an open case waits on, with the `args` an observation must match. Answer them from the world.
   - `unseatedDebts`: debts no active seat owes. Bind a seat for its role, or escalate.
   - `unreadSeats`: seats with delivered messages they have not read. Nudge them.
   - `openReceipts` and `nextDeadline`: acks still owed, and the earliest deadline in ms since the epoch. Tick the clock at or after it.
   - `endedSeats`: seats whose cases have all closed or been cancelled. Close them.

2. Apply host inputs. The file is a JSON list of `telar.scenario/1` inputs that name cases and seats by their real ids. Each input is one batch, and the first refusal stops the run with its engine code.

   ```sh
   cat > inputs.json <<'EOF'
   [{"kind": "world-event", "event": {"kind": "check", "check": "ci.green", "args": {"head": "abc123"}, "ok": true}}]
   EOF
   telar apply --trail "$TRAIL" inputs.json
   ```

## Errors

Every refusal exits 1 and prints `<CODE>: <detail>` on stderr. `DEBT_NOT_OPEN` means the debt is gone or was never yours: show again. `MESSAGE_NOT_DELIVERED` means the message was withheld from you. `TRAIL_ERROR` and `REPLAY_ERROR` mean the trail path or file is wrong: stop and report it.
