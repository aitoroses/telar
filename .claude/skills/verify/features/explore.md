# Explore

`telar explore --depth <n> [--max-states <m>]` runs each scenario the installation's `install:test` returns as a seed, then searches every world reachable within the depth through the engine's own queries: answers to shown debts, check observations, deadlines and reads. It prints one `telar.explore.v1` report per scenario, one per line, and exits 0 with no violation, 1 on a violation, 2 on bad usage or a seed that does not pass. It writes no trail.

## Sub-features

- `ex-clean`: `explore/clean` reports `"worlds": 2` and `"violations": []`.
- `ex-stranded`: `explore/zero-part-split` reports one `STRANDED` violation, `exit=1`.
- `ex-plugin`: `explore/withheld-brief` under the `gate.fills.js` installation reports `"violations": []`. Without the fill the seed is `UNSUPPORTED`, `exit=2`.
- `ex-usage`: no `--depth`, a scenario path or a context flag gives `error: usage: telar explore --depth <n> [--max-states <m>]`, `exit=2`.

## How to get to it (user POV)

- Return the scenarios from the installation's `test`, `telar init`, then `telar explore --depth 4`.

## Driving it with verify.sh

Preconditions: baseline.

- `$S installation "$RUN" ex explore/clean.scenario.json explore/zero-part-split.scenario.json`, `init` in `ex`, then `$S in "$RUN" ex ex-run explore --depth 4`: two report lines, `exit=1`. `jq -c '{scenario,worlds,violations:[.violations[].code]}' "$RUN/ex-run.stdout"` shows `explore/clean` with no violations and `explore/zero-part-split` with `STRANDED`.
- `$S installation "$RUN" w --fills gate.fills.js explore/withheld-brief.scenario.json`, `init` in `w`, `explore --depth 4`: `"violations": []`, `exit=0`.
- `$S in "$RUN" ex ex-usage explore`: the usage line, `exit=2`.

## Gotchas

- The exit code is the worst over all scenarios: 2 beats 1 beats 0.
- The search starts only from worlds the scenarios reach. A branch that needs specific data stays unexplored unless a scenario holds a payload for it.
