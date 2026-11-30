# Replay a trail

`telar scenario replay <trail.sqlite>` opens an existing SQLite trail, rebuilds the world from its facts with the standard validators, and reports how many cases and entries it holds. It never launches a plugin.

## Sub-features

- `replay-ok` prints `REPLAY_OK <trail>: <c> cases, <e> entries` and exits 0.
- `replay-missing` prints `REPLAY_ERROR <trail>: file not found under granted root: <file>` and exits 1.
- `replay-no-plugin` replays a trail written with a plugin without launching the plugin.

## How to get to it (user POV)

- Run `telar scenario replay <trail.sqlite>` on a trail that `telar apply --trail <trail.sqlite>` wrote.

## Driving it with verify.sh

Preconditions: baseline.

- **Trail.** Run `$S run "$RUN" run-trail apply --trail run.sqlite --spec apply.spec.json apply-open.json`: three JSON lines, `exit=0`.
- **Replay.** Run `$S run "$RUN" replay scenario replay run.sqlite`. Stdout is `REPLAY_OK run.sqlite: 2 cases, 3 entries` and `exit=0`.
- **Missing trail.** Run `$S run "$RUN" replay-missing scenario replay none.sqlite`. Stderr starts with `REPLAY_ERROR none.sqlite: file not found` and `exit=1`.
- **No plugin launch.** See `plugin-replay` in [Stdio plugins](./stdio-plugins.md).

## Gotchas

- Replay never creates a file. A typo in the path is `REPLAY_ERROR`, not an empty trail.
- The entry count equals the row count of `facts` in the `$S trail` dump. Compare the two.
