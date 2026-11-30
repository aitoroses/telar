# Host and seats

`telar host --once` runs one pass of the installation from its configuration: it creates the home and trail on the first run, opens each initial case once, binds seats for unseated debts, observes awaited checks through the check command, and prints the host view. A seat then works under `TELAR_SEAT`: `show` prints its view, `answer <case>` prints the draft, `answer <case> <file> --dry-run` checks a payload, and `answer <case> <file>` submits it. When the spec has a send hook, `answer` runs it on the draft and on the submitted file.

## Sub-features

- `host-open` opens the two initial cases and binds a `lead` seat on the first pass.
- `seat-show` lists the lead's two `ans` debts.
- `seat-draft` prints a `telar.draft/1` draft whose `answer` skeleton names `head`.
- `seat-dry-run` returns field problems for an empty `head` (exit 1) and `{"ok":true,"fields":[]}` for a filled one.
- `seat-submit` records the answer (`ANSWER_RECORDED c-000001 s-000001`).
- `host-check` observes `ci.green` once `checks.green` exists, and the case closes.
- `send-denied` refuses a payload the send hook denies with `SEND_DENIED: verify-deny`.

## How to get to it (user POV)

- `telar init ./installation.mjs`, add `initialCases`, `seating` and `checks` to `telar.config.ts`, then `telar host --once`.
- The host gives each seat `TELAR_SEAT=<installation>/<seat>`; the seat runs `telar show` and `telar answer`.

## Driving it with verify.sh

Preconditions: baseline.

1. `$S installation "$RUN" h host.scenario.json`, `$S in "$RUN" h h-init init ./installation.mjs`, `$S configure "$RUN" h host.settings.js`.
2. `$S in "$RUN" h h-host host --once`: the host view lists `seats: [{"role":"lead","seat":"s-000001"}]`, `exit=0`.
3. `VERIFY_SEAT=fixture/s-000001 $S in "$RUN" h h-show show`: `debts` holds `c-000001` and `c-000002`, shape `ans`.
4. `VERIFY_SEAT=fixture/s-000001 $S in "$RUN" h h-draft answer c-000001`: a `telar.draft/1` draft, `exit=0`.
5. Write `{"head":""}` to `SCRATCH/h/bad.json` and `{"head":"abc"}` to `SCRATCH/h/good.json`. `answer c-000001 bad.json --dry-run`: `INVALID_ANSWER_SHAPE` with `/head` `too-short`, `exit=1`. `answer c-000001 good.json --dry-run`: `{"ok":true,"fields":[]}`, `exit=0`.
6. `answer c-000001 good.json`: `ANSWER_RECORDED c-000001 s-000001 (2 entries)`, `exit=0`.
7. `touch "$SCRATCH/checks.green"`, then `$S in "$RUN" h h-host2 host --once`. `$S trail "$RUN" fixture` ends with `check-observed`, `step-taken`, `case-closed`.
8. Send hook: `$S installation "$RUN" a --fills gate.fills.js ack.scenario.json`, `init` in `a`, `$S configure "$RUN" a ack.settings.js`, `host --once`. Write `{"answer":{},"note":"a secret"}` to `SCRATCH/a/secret.json`; `VERIFY_SEAT=guild/s-000001 $S in "$RUN" a a-denied answer c-000001 secret.json --dry-run`: `SEND_DENIED: verify-deny`, `exit=1`.

## Gotchas

- The host seats roles lazily: a role is bound only when it owes a debt no seat covers, so the `ack` journey's `lead` appears on the pass after the writer answers.
- The send hook sees the whole file text, so a denied word anywhere in the file is denied, even outside `answer`.
- `answer <case>` pays only the state debt on the case. Name the message id to pay an ack debt ([Message acks](./acks.md)).
