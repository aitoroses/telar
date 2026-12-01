# The lock

`telar.lock` sits beside `telar.config.ts` and pins, by SHA-256, the installations that the configuration imports. Its format is `telar.lock/1` ([schema](../design/telar.lock.v1.schema.json)). The team commits it.

```json
{"format":"telar.lock/1","imports":[{"source":"./demo.telar.json","sha256":"<64 hex>"}]}
```

## What it pins

An entry pins an installation bundle: a `<name>.telar.json` file that `telar build` wrote ([telar.bundle/1](../design/telar.bundle.v1.schema.json)), imported by a relative path or as `github:<owner>/<repo>@<tag>`. The `sha256` is the hash of the bundle file itself, so a local path and a GitHub release are pinned the same way. telar loads an installation only from a bundle: a configuration that imports a module declaring an installation (one that exports `declare`) is refused with `INSTALLATION_NOT_BUNDLED`, whose fix is `telar build`.

A `github:` import resolves to the release's one `*.telar.json` asset. telar keeps each bundle it downloads in `~/.cache/telar/installations/<sha256>.telar.json`, so every verb except `init` and `update` reads the locked bundle from the cache by its hash, and fetches it again only on a miss.

A bundle records the telar version that built it. telar refuses one from a newer telar, or from another major version (another minor version while telar is 0.x), with `TELAR_VERSION`.

The team's own modules, such as helpers that `telar.config.ts` imports, are not pinned. They live in the team's repository, and Git versions them.

## Which verb writes it

| Verb | Lock |
|---|---|
| `telar init <installation>` | Writes the first lock. |
| `telar update` | Pins the installation imports as they are now, prints each `source` with its old and new hash, and rewrites the lock. Entries for modules that are no longer installation imports are dropped. |
| Every other verb that loads the configuration (`check`, `test`, `adopt`, `host`, `query`) | Verifies the lock and never writes it. |

When the installation imports no longer match the lock, `telar check` refuses with `LOCK_STALE`. Run `telar update`, review the hashes it prints, then run `telar check`.

An older lock can hold entries for modules that are not bundles, such as a raw `installation.mjs`. `telar check` refuses it with `LOCK_STALE` until the configuration imports a bundle and `telar update` rewrites the lock.
