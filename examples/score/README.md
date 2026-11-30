# Run the score team

Copy this directory anywhere and put the built `telar` binary on your path. Run these commands from the copy.

```sh
telar check
```

`telar.config.ts` imports the bundled installation. It is written with `defineInstallation` and `defineEvaluator` from `telar/spec`, which telar supplies when it loads the bundle, so the bundle keeps that import external. `telar.lock` pins its bytes. The scenario keeps a tied case open and delivers a decision when the votes reach a majority.

To rebuild the bundle as an installation author, run `pnpm install --frozen-lockfile` and `pnpm bundle`. After rebuilding the bundle, run `telar update` to lock it again. From the repository root, `just test` runs `check.sh`, which runs this copy with `telar` alone and fails when the bundle is not the build of `installation.ts`.
