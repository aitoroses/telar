# Apply host inputs to a live trail

`telar apply --trail T [--spec S.json] [--plugin …] <inputs.json | ->` applies a JSON array of `telar.scenario/1` inputs to a stored trail, one batch per input, in order. Inputs name cases, seats and messages by their real ids (`c-000001`, `s-000001`, `f-000006`), not by `$alias`, and `bind-seat` needs no `as`. With `--spec` it installs the spec on a missing trail first. Each input is checked against the scenario schema before anything is written, so a supplied field of the wrong type (`"parent": 12`) exits 1 with `INVALID_INPUT: inputs[<i>].<field>`. Each written entry prints as one JSON line on stdout. The first refused input stops the run with `<CODE>: inputs[<i>]: <reason>` on stderr and `exit=1`, and the entries before it stay written. A first bound hit is accepted, not refused: its `bound-limit-reached` entry prints, stderr gets `notice: BOUND_REACHED: inputs[<i>]: …`, and the run continues. Every writer (`apply`, `answer`) holds the trail lock from replay to commit, so concurrent writers wait instead of committing from a stale replay. The live clock is the wall clock, raised to the last entry + 1 ms when the trail is ahead of it. A `clock` input with an `at` before the last entry is raised the same way.

## Sub-features

- `apply-install` installs `apply.spec.json` and applies `apply-open.json`: two `case-opened` lines (`c-000001`, `c-000002`) and one `seat-bound` line (`s-000001`).
- `apply-writers` runs two `answer` processes at once on the same trail. Both print `ANSWER_RECORDED`, and the trail's `seq` column has no gap.
- `apply-check` applies `apply-green.json`: a `world-event` for `ci.green` closes `c-000001` (`check-observed`, `step-taken`, `case-closed`), and `clock` with `advanceMs: 0` ticks at the wall clock (`clock-advanced`).
- `apply-refused` applies `apply-refused.json`: the first cancel lands, the second stops the run with `UNKNOWN_CASE: inputs[1]:`, and the third input never runs.
- `apply-exists` refuses `--spec` on a trail that already holds a spec with `TRAIL_EXISTS`.
- `apply-stdin` reads the inputs from stdin when the path is `-`.
- `apply-replay` proves the stored trail with a separate `scenario replay`.

## How to get to it (user POV)

- `telar apply --trail live.sqlite --spec apply.spec.json apply-open.json`, then `telar draft …`, `telar answer …`, and further `telar apply --trail live.sqlite <inputs>`.

## Driving it with verify.sh

Preconditions: baseline. Use one trail, `live.sqlite`, through every step, in this order.

1. `$S run "$RUN" install apply --trail live.sqlite --spec apply.spec.json apply-open.json`: three JSON lines, `exit=0`.
2. `$S run "$RUN" draft-a draft --trail live.sqlite --seat s-000001 --case c-000001 --out a.draft.json`, and the same as `draft-b` for `c-000002` into `b.draft.json`. Set `.answer.head` with `jq` into `a.json` and `b.json`.
3. `$S run "$RUN" answer-a answer --trail live.sqlite a.json & $S run "$RUN" answer-b answer --trail live.sqlite b.json & wait`: both print `ANSWER_RECORDED c-00000N s-000001 (2 entries)`.
4. `$S run "$RUN" green apply --trail live.sqlite apply-green.json`: four lines, the last `clock-advanced`, `exit=0`.
5. `$S run "$RUN" refused apply --trail live.sqlite apply-refused.json`: one `case-cancelled` line, stderr `UNKNOWN_CASE: inputs[1]: …`, `exit=1`.
6. `$S run "$RUN" reinstall apply --trail live.sqlite --spec apply.spec.json apply-open.json`: `TRAIL_EXISTS: …`, `exit=1`.
7. `echo '[{"kind":"clock","advanceMs":0}]' | (cd "$SCRATCH" && "$BIN" apply --trail live.sqlite -)`, with `BIN` the binary path `doctor` printed: one `clock-advanced` line. `run` has no stdin, so this step runs the binary directly.
8. `$S run "$RUN" replay scenario replay live.sqlite`: `REPLAY_OK live.sqlite: 2 cases, 13 entries`. `$S trail "$RUN" live.sqlite` shows `seq` 1 to 13 with no gap and `at_ms` never decreasing.

## Gotchas

- An input file is parsed whole before the trail opens. One malformed input refuses the file with `INVALID_INPUT` and writes nothing. Namespaced extension inputs (`guild.thing`) are not live inputs.
- A refusal reason can still say `unbound case alias $c-000009`. The code (`UNKNOWN_CASE`) is the contract, not the text.
- Entries from one `apply` share one timestamp. Only a later process moves the clock.
- Without `--spec`, `apply` needs an existing trail. With `--spec`, it needs a trail with no spec yet.
