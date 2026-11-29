# Run the score team

Copy this directory anywhere and put the built `telar` binary on your path. Run these commands from the copy.

```sh
telar check
telar scenario run --trail score.sqlite majority.scenario.json
telar scenario replay score.sqlite
```

`telar.config.ts` imports the bundled installation. `telar.lock` pins its bytes. The scenario keeps a tied case open and delivers a decision when the votes reach a majority.

To rebuild the bundle as an installation author, run `pnpm install --frozen-lockfile` and `pnpm bundle`. Run `telar check` after rebuilding the bundle to update the lock.
