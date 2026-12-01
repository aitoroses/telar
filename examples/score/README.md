# Run the score team

`installation.ts` is an installation written on `telar/spec` with `defineInstallation` and `defineEvaluator`. Its scenario keeps a tied case open and delivers a decision when the votes reach a majority. `telar.config.ts` is the team's configuration, and it imports the built module.

Build the module as an installation author does. Build the `telar` package once (`pnpm --dir ../../packages/telar install --frozen-lockfile` and `pnpm --dir ../../packages/telar build`), then run `pnpm install --frozen-lockfile` and `pnpm bundle`. `pnpm bundle` runs `telar-module`, which writes `installation.mjs`, stamped with the SDK version that made it, and keeps `telar/spec` external, because telar supplies it when it loads the module. The built module and its lock are not committed: they follow the telar version.

Then run the team with the `telar` binary alone:

```sh
telar update
telar check
telar build installation.mjs installation.d.mts
```

`telar update` pins the module in `telar.lock`, and `telar check` runs the scenario. `telar build` packs the module and its types into `score.telar.json`. From the repository root, `just test` runs `check.sh`, which does all of this in a scratch copy, with `telar` alone on the path for the team.
