# Message acks

A message kind can declare an ack: `read` or `answer`, due `within` ms, with an `onMiss` policy that redelivers or opens a case. A seat records `message-read` with a `read` input and pays an `answer` ack with `answer --message` or an `answer` input that names the message. A clock tick past the deadline records `ack-missed` and runs its action in the same batch. Replay, from `scenario replay` or from any command that opens a stored trail, re-runs the live staging of every batch that holds a clock tick, a receipt or a due miss, and refuses a trail that differs from it in any entry.

## Sub-features

- `ack-plugin` refuses an ack spec without its send hook: the shipped `t9a-ack.spec.json` declares `hooks.send` (`guild.send`).
- `ack-read` records `message-read` before the deadline, and then no miss follows (`t9a-ack-read-met`).
- `ack-answer` pays an `answer` ack on a closed case, and a second ack is refused with `DEBT_NOT_OPEN` (`t9a-ack-answer-closed`).
- `ack-misses` redelivers on the first miss, opens a `missed-ack` case on the second, then stays silent (`t9a-ack-two-misses`).
- `ack-withheld` refuses a read from a seat whose delivery the send hook denied (`t9a-ack-withheld-read`).
- `ack-draft` drafts an ack debt with `draft --message`, checks it with `check` and records it with `answer`.
- `ack-tamper` refuses a corrupted trail with `REPLAY_ERROR` on both replay paths: `scenario replay` and `draft --trail`.

## How to get to it (user POV)

- `telar scenario explore <scenario> --depth 0 --plugin guild --exec <gate> --arg <dir>` runs a scenario and its expectations.
- `telar apply --plugin guild --exec <gate> --arg <dir> --trail <db> --spec t9a-ack.spec.json <inputs.json>` stores a trail, then `telar scenario replay <db>`.
- `telar draft --plugin ... --trail <db> --seat <seat> --case <case> --message <fact-id> --out <file>`, then `telar check --plugin ... --trail <db> <file>` and `telar answer --plugin ... --trail <db> <file>`.

## Driving it with verify.sh

Preconditions: baseline. `gate.sh` is the send hook. Start it as `--plugin guild --exec "$SCRATCH/gate.sh" --arg "$SCRATCH/<dir>"`. It allows each call, or pops the next line of `<dir>/verdicts` (`allow` or `deny`) when that file has one. It records each call frame in `<dir>/calls` and each launch in `<dir>/launches`. Below, `G` stands for `--plugin guild --exec "$SCRATCH/gate.sh" --arg "$SCRATCH/gate"`. In zsh, keep it in an array or write the flags out, because zsh does not split `$G`.

- **No hook.** `$S run "$RUN" ack-none scenario explore t9a-ack-read-met.scenario.json --depth 1`: stderr has `does not pass: Unsupported` and `hooks.send (guild.send) requires --plugin guild`, `exit=2`.
- **Shipped scenarios.** For `s` in `read-met`, `answer-closed`, `two-misses`: `$S run "$RUN" exp-$s scenario explore t9a-ack-$s.scenario.json --depth 0 $G` exits 0 with `"violations":[]`. A seed that does not pass exits 2, so `exit=0` proves the scenarios' own `expect` blocks: the read, the closed-case ack and `DEBT_NOT_OPEN`, and the miss sequence (`ack-missed` attempt 1 `redeliver`, attempt 2 `open`, then none).
- **Stored misses.** [`ack-two-misses.json`](../fixtures/ack-two-misses.json) is the `two-misses` scenario's inputs with real ids: `open`, `bind-seat` `writer` and `lead`, the writer's `answer` on `c-000001`, then `clock` inputs of 1001, 1001 and 60000 ms. `$S run "$RUN" two-misses apply $G --trail two-misses.sqlite --spec t9a-ack.spec.json ack-two-misses.json` exits 0. `$S trail "$RUN" two-misses.sqlite` shows 17 rows: `ack-missed` at seq 11 and 15, the redelivery's `extension-observed` and `message-delivered` at 12 and 13, and the `missed-ack` `case-opened` (`c-000002`) at 16. `scenario replay two-misses.sqlite` prints `REPLAY_OK two-misses.sqlite: 2 cases, 17 entries`.
- **Withheld.** `mkdir "$SCRATCH/deny"; printf 'deny\ndeny\n' > "$SCRATCH/deny/verdicts"`, and let `D` be `G` with `--arg "$SCRATCH/deny"`. [`ack-withheld.json`](../fixtures/ack-withheld.json) opens a case, seats a `writer` and a `lead`, and sends a `brief` to `lead`. `$S run "$RUN" withheld apply $D --trail withheld.sqlite --spec t9a-ack.spec.json ack-withheld.json` exits 0. Then `echo '[{"kind":"read","seat":"s-000002","message":"f-000004"}]' > "$SCRATCH/read-l.json"` and `apply $D --trail withheld.sqlite read-l.json` is refused: `MESSAGE_NOT_DELIVERED: inputs[0]: seat s-000002 has no recorded delivery of message f-000004`, `exit=1`. Then apply `[{"kind":"clock","advanceMs":1001}]` from a file (`exit=0`). `scenario replay withheld.sqlite` prints `REPLAY_OK withheld.sqlite: 1 cases, 7 entries`, and `$S trail` shows one `message-withheld` row and no `message-read` or `ack-missed`, because a message withheld from every seat owes no receipt. `deny/calls` has 1 line.
- **Draft, check, answer.** [`ack-owed.json`](../fixtures/ack-owed.json) is the first four `two-misses` inputs, the `lead` seat labelled `model: m-1`: the case closes owing an `ask` ack. `$S run "$RUN" owed apply $G --trail owed.sqlite --spec t9a-ack.spec.json ack-owed.json` exits 0, and `scenario replay owed.sqlite` prints `REPLAY_OK owed.sqlite: 1 cases, 9 entries`. The message id is `sqlite3 "$SCRATCH/owed.sqlite" "select id from facts where kind='message-recorded'"` (`f-000006`). Then:
  - `draft $G --trail owed.sqlite --seat s-000002 --case c-000001 --message f-000006 --out ack.draft.json` prints `DRAFT_WRITTEN ack.draft.json`. Its `.debt` is `{"case":"c-000001","message":"f-000006","role":"lead","seat":"s-000002","shape":"ack","variants":["Cannot","Understood","WillDo"]}`.
  - Set `.answer` with `jq` to `{"_tag":"Cannot"}` in `ack-bad.json` and to `{"_tag":"WillDo"}` in `ack-good.json`. `check $G --trail owed.sqlite ack-bad.json` prints `INVALID_ANSWER_SHAPE` with a `missing` problem at `/reason`, `exit=1`. `check ... ack-good.json` prints `{"ok":true,"fields":[]}`.
  - `answer $G --trail owed.sqlite ack-good.json` prints `ANSWER_RECORDED c-000001 s-000002 (4 entries)`. A separate `scenario replay owed.sqlite` prints `REPLAY_OK owed.sqlite: 1 cases, 13 entries`. The same `answer` again prints `DEBT_NOT_OPEN: seat s-000002 has no open debt on case c-000001`, `exit=1`.
- **Corrupted trail, both paths.** First check that path 2 opens the clean trail: `draft $G --trail two-misses.sqlite --seat s-000002 --case c-000001 --out base.draft.json` stops at `DEBT_NOT_OPEN`, so a later `REPLAY_ERROR` means replay refused the trail. For each row, run `$S tamper "$RUN" two-misses.sqlite <name>.sqlite "<sql>"`, then `scenario replay <name>.sqlite` (path 1, `replay_from_store_with`) and the same `draft` with `--trail <name>.sqlite` (path 2, `Engine::open_existing`). Both print `REPLAY_ERROR` with the reason shown and `exit=1`.

| Name | SQL | Reason |
|---|---|---|
| `removed-miss` | `delete from facts where seq in (15, 16)` | `batch b-000006 omits a due ack-missed` |
| `removed-redelivery` | `delete from facts where seq in (12, 13)` | `no recorded hook observation left to consume` |
| `phantom-id` | `update facts set id = 'f-999999' where seq = 13` | `batch b-000005 differs from what live staging writes at entry 3` |
| `forged-provenance` | `update facts set method = 'forged' where seq = 11` | `batch b-000005 differs from what live staging writes at entry 1` |

## Gotchas

- Sequence numbers in the tamper table hold for `two-misses.sqlite` as the inputs above write it. Dump it with `$S trail` first if the inputs or the spec change.
- `tamper` edits a copy. It drops the copy's append-only triggers, so never point it at a trail you want to keep as evidence of a clean run.
- `draft`, `check` and `answer` take the plugin flags too: they reopen the trail through `Engine::open_existing`, which requires the send hook the spec declares.
- `scenario explore` stores no trail. Only a trail from `apply` and a separate `scenario replay` prove storage.
- Entries from one `apply` share one timestamp, and each `clock` input moves it by its `advanceMs`, so one `apply` can cross both ack deadlines.
