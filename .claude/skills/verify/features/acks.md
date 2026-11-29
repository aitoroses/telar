# Message acks

A message kind can declare an ack: `read` or `answer`, due `within` ms, with an `onMiss` policy that redelivers or opens a case. A seat records `message-read` with a `read` input and pays an `answer` ack with `answer --message` or a scenario `answer` step that names the message. A clock tick past the deadline records `ack-missed` and runs its action in the same batch. Replay, from `scenario replay` or from any command that opens a stored trail, re-runs the live staging of every batch that holds a clock tick, a receipt or a due miss, and refuses a trail that differs from it in any entry.

## Sub-features

- `ack-plugin` refuses an ack spec without its send hook: the shipped `t9a-ack.spec.json` declares `hooks.send` (`guild.send`).
- `ack-read` records `message-read` before the deadline, and then no miss follows (`t9a-ack-read-met`).
- `ack-answer` pays an `answer` ack on a closed case, and a second ack is refused with `DEBT_NOT_OPEN` (`t9a-ack-answer-closed`).
- `ack-misses` redelivers on the first miss, opens a `missed-ack` case on the second, then stays silent (`t9a-ack-two-misses`).
- `ack-withheld` refuses a read from a seat whose delivery the send hook denied (`t9a-ack-withheld-read`).
- `ack-draft` drafts an ack debt with `draft --message`, checks it with `check` and records it with `answer`.
- `ack-tamper` refuses a corrupted trail with `REPLAY_ERROR` on both replay paths: `scenario replay` and `draft --trail`.

## How to get to it (user POV)

- `telar scenario run --plugin guild --exec <gate> --arg <dir> --trail <db> -- <scenario>`, then `telar scenario replay <db>`.
- `telar draft --plugin ... --trail <db> --seat <seat> --case <case> --message <fact-id> --out <file>`, then `telar check --plugin ... --trail <db> <file>` and `telar answer --plugin ... --trail <db> <file>`.

## Driving it with verify.sh

Preconditions: baseline. `gate.sh` is the send hook. Start it as `--plugin guild --exec "$SCRATCH/gate.sh" --arg "$SCRATCH/<dir>"`. It allows each call, or pops the next line of `<dir>/verdicts` (`allow` or `deny`) when that file has one. It records each call frame in `<dir>/calls` and each launch in `<dir>/launches`. Below, `G` stands for `--plugin guild --exec "$SCRATCH/gate.sh" --arg "$SCRATCH/gate"`. In zsh, keep it in an array or write the flags out, because zsh does not split `$G`.

- **No hook.** `$S run "$RUN" ack-none scenario run t9a-ack-read-met.scenario.json`: stderr has `hooks.send (guild.send) requires --plugin guild`, `exit=2`.
- **Shipped scenarios.** For `s` in `read-met`, `answer-closed`, `two-misses`: `$S run "$RUN" ack-$s scenario run $G --trail $s.sqlite -- t9a-ack-$s.scenario.json` prints `PASSED`, then `$S run "$RUN" ack-$s-replay scenario replay $s.sqlite` prints `REPLAY_OK read-met.sqlite: 1 cases, 12 entries`, `answer-closed.sqlite: 1 cases, 11 entries` and `two-misses.sqlite: 2 cases, 17 entries`. The scenarios' own `expect` blocks prove the read, the closed-case ack and `DEBT_NOT_OPEN`, and the miss sequence (`ack-missed` attempt 1 `redeliver`, attempt 2 `open`, then none).
- **Withheld.** `mkdir "$SCRATCH/deny"; printf 'deny\ndeny\n' > "$SCRATCH/deny/verdicts"`, then run `t9a-ack-withheld-read.scenario.json` with `--arg "$SCRATCH/deny"` and `--trail withheld.sqlite`. Expect `PASSED` and `REPLAY_OK withheld.sqlite: 1 cases, 7 entries`. `$S trail "$RUN" withheld.sqlite` shows one `message-withheld` row and no `message-read` or `ack-missed`, because a message withheld from every seat owes no receipt. `deny/calls` has 1 line.
- **Draft, check, answer.** `$S run "$RUN" owed scenario run $G --trail owed.sqlite -- ack-owed.scenario.json` (the first four steps of `answer-closed`: the case closes owing an `ask` ack). The message id is `sqlite3 "$SCRATCH/owed.sqlite" "select id from facts where kind='message-recorded'"` (`f-000006`). Then:
  - `draft $G --trail owed.sqlite --seat s-000002 --case c-000001 --message f-000006 --out ack.draft.json` prints `DRAFT_WRITTEN ack.draft.json`. Its `.debt` is `{"case":"c-000001","message":"f-000006","role":"lead","seat":"s-000002","shape":"ack","variants":["Cannot","Understood","WillDo"]}`.
  - Set `.answer` with `jq` to `{"_tag":"Cannot"}` in `ack-bad.json` and to `{"_tag":"WillDo"}` in `ack-good.json`. `check $G --trail owed.sqlite ack-bad.json` prints a `missing` problem at `/reason`, `exit=1`. `check ... ack-good.json` prints `{"ok":true,"fields":[]}`.
  - `answer $G --trail owed.sqlite ack-good.json` prints `ANSWER_RECORDED c-000001 s-000002 (1 entries)`. A separate `scenario replay owed.sqlite` prints `REPLAY_OK owed.sqlite: 1 cases, 10 entries`. The same `answer` again prints `DEBT_NOT_OPEN`, `exit=1`.
- **Corrupted trail, both paths.** First check that path 2 opens the clean trail: `draft $G --trail two-misses.sqlite --seat s-000002 --case c-000001 --out base.draft.json` stops at `DEBT_NOT_OPEN`, so a later `REPLAY_ERROR` means replay refused the trail. For each row, run `$S tamper "$RUN" two-misses.sqlite <name>.sqlite "<sql>"`, then `scenario replay <name>.sqlite` (path 1, `replay_from_store_with`) and the same `draft` with `--trail <name>.sqlite` (path 2, `Engine::open_existing`). Both print `REPLAY_ERROR` with the reason shown and `exit=1`.

| Name | SQL | Reason |
|---|---|---|
| `removed-miss` | `delete from facts where seq in (15, 16)` | `batch b-000006 omits a due ack-missed` |
| `removed-redelivery` | `delete from facts where seq in (12, 13)` | `no recorded hook observation left to consume` |
| `phantom-id` | `update facts set id = 'f-999999' where seq = 13` | `batch b-000005 differs from what live staging writes at entry 3` |
| `forged-provenance` | `update facts set method = 'forged' where seq = 11` | `batch b-000005 differs from what live staging writes at entry 1` |

## Gotchas

- Sequence numbers in the tamper table hold for `two-misses.sqlite` as the shipped scenario writes it. Dump it with `$S trail` first if the scenario changes.
- `tamper` edits a copy. It drops the copy's append-only triggers, so never point it at a trail you want to keep as evidence of a clean run.
- `draft`, `check` and `answer` take the plugin flags too: they reopen the trail through `Engine::open_existing`, which requires the send hook the spec declares.
- `PASSED ... replay ok` replays in memory. Only the separate `scenario replay` proves the stored trail.
