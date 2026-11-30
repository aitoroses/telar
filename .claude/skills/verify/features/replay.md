# Replay

`telar replay` replays the installation's home trail and compares it with the live staging of every batch. It finds the installation from `TELAR_SEAT`, or from `telar.config.ts` in the working directory, and takes no arguments.

## Sub-features

- `replay-host` prints `REPLAY_OK <installation> (<trail>): <c> cases, <e> entries` from the configuration directory.
- `replay-seat` prints the same under `VERIFY_SEAT`.
- `replay-none` refuses a home with no trail with `{"code":"NO_TRAIL",...}`, `exit=1`.
- `replay-tamper` refuses a trail with a deleted or altered fact with `{"code":"REPLAY_FAILED",...}`, `exit=1`.
- `replay-args` refuses any argument with `error: usage: telar replay`.

## How to get to it (user POV)

- `telar replay` where `telar.config.ts` is, or with `TELAR_SEAT` set.

## Driving it with verify.sh

Preconditions: the [Host and seats](./host.md) journey up to step 6, or any installation whose `host --once` ran.

- `$S in "$RUN" h r-host replay`: `REPLAY_OK fixture (...): 2 cases, ...`, `exit=0`.
- `VERIFY_SEAT=fixture/s-000001 $S in "$RUN" h r-seat replay`: the same line.
- Before `host` runs in a fresh installation directory, `replay`: `NO_TRAIL`, `exit=1`.
- `$S tamper "$RUN" fixture r-del "delete from facts where seq = (select max(seq) from facts where kind = 'answer-recorded')"`, then `replay`: `REPLAY_FAILED`, `exit=1`. `$S tamper "$RUN" fixture r-restore` restores the clean trail.
- `$S in "$RUN" h r-args replay trail.sqlite`: `error: usage: telar replay`, `exit=1`.

## Gotchas

- Not every edit is caught: a payload change that the spec still admits and the engine re-stages the same way replays clean. Delete a fact, or change one the next batch depends on.
- `tamper` snapshots the trail at its first call. Take it after the trail holds the facts you corrupt.
