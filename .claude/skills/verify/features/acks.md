# Message acks

A message kind can declare an ack: `read` or `answer`, due `within` ms, with an `onMiss` policy that redelivers or opens a case. A seat records `message-read` with `telar read <message>` and pays an `answer` ack with `telar answer <message> <file>`. A deadline past due records `ack-missed` and runs its action in the same batch. `telar replay` re-runs the live staging of every batch that holds a clock tick, a receipt or a due miss, and refuses a trail that differs from it.

## Sub-features

- `ack-hook`: the `t9a-ack` spec declares `hooks.send` (`guild.send`), so its scenarios are `UNSUPPORTED` without the `gate.fills.js` installation.
- `ack-scenarios`: under that installation the shipped `t9a-ack-read-met`, `answer-closed`, `two-misses` and `withheld-read` scenarios pass, proving their own `expect` blocks (the read, the closed-case ack and `DEBT_NOT_OPEN`, the miss sequence, the read refused after a withheld delivery).
- `ack-live`: a live writer answer sends the lead a `brief` (read ack) and an `ask` (answer ack). The lead reads the brief, drafts the ack by message id, gets field problems for a missing tag, and records it.
- `ack-tamper`: a trail with a deleted `answer-recorded` fact is refused by `replay` with `REPLAY_FAILED`.

## How to get to it (user POV)

- The installation fills `hook:guild.send`. The host runs; the lead, under `TELAR_SEAT`, runs `telar show`, `telar read <message>` and `telar answer <message> [file]`.

## Driving it with verify.sh

Preconditions: baseline.

- **Scenarios.** `$S installation "$RUN" t9 --fills gate.fills.js t9a-ack-read-met.scenario.json t9a-ack-answer-closed.scenario.json t9a-ack-two-misses.scenario.json t9a-ack-withheld-read.scenario.json`, `init` in `t9`, then `$S in "$RUN" t9 t9-test test`: four `PASSED` lines and `TESTED guild (4 scenarios, 0 trail proofs)`, `exit=0`. The same scenarios in an installation built without `--fills` are `UNSUPPORTED`, `exit=2`.
- **Live.** `$S installation "$RUN" a --fills gate.fills.js ack.scenario.json`, `init` in `a`, `$S configure "$RUN" a ack.settings.js`, `$S in "$RUN" a a-host host --once` (seat `s-000001`, writer). Write `{}` to `SCRATCH/a/ok.json`; `VERIFY_SEAT=guild/s-000001 $S in "$RUN" a a-submit answer c-000001 ok.json`: `ANSWER_RECORDED c-000001 s-000001 (4 entries)`. A second `host --once` seats the lead (`s-000002`) and its `openReceipts` list `f-000006` (`read`) and `f-000007` (`answer`). Then, as `VERIFY_SEAT=guild/s-000002`:
  - `read f-000006`: `READ_RECORDED c-000001 s-000002 f-000006 (4 entries)`.
  - `answer f-000007`: a draft whose `.debt` is `{"case":"c-000001","message":"f-000007","role":"lead","seat":"s-000002","shape":"ack","variants":["Cannot","Understood","WillDo"]}`.
  - `answer f-000007` with the draft's `answer` (`{"_tag":null}`): `INVALID_ANSWER_SHAPE` at `/_tag`, `exit=1`. With `{"_tag":"Understood"}`: `ANSWER_RECORDED c-000001 s-000002 (1 entries)`.
  - `$S in "$RUN" a a-replay replay`: `REPLAY_OK guild (...): 1 cases, 17 entries`.
- **Tamper.** `$S tamper "$RUN" guild a-del "delete from facts where seq = (select max(seq) from facts where kind = 'answer-recorded')"`, then `replay`: `REPLAY_FAILED`, `exit=1`. `$S tamper "$RUN" guild a-restore` restores the clean trail.

## Gotchas

- Fact and seat ids hold for the fixtures as shipped. Read them from `show` and `$S trail` first if the spec or settings change.
- `answer <case>` never pays an ack debt. Name the message.
- `test` stores no trail. Only a host trail and a separate `replay` prove storage.
