# Run the score team

Copy this directory anywhere and put the built `telar` binary on your path. Run these commands from the copy.

```sh
telar scenario run --trail score.sqlite majority.scenario.json
telar scenario replay score.sqlite
```

`telar.config.ts` imports the bundled installation. `telar.lock` pins its bytes. The scenario keeps a tied case open and delivers a decision when the votes reach a majority.

To rebuild the bundle as an installation author, run `pnpm install --frozen-lockfile` and `pnpm bundle`. After changing the bundle, remove the old example lock and run the scenario to have telar write the new lock.
