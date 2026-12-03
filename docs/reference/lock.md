# The lock

`telar.lock` sits beside `telar.config.ts` and pins, by SHA-256, the [installations](../learn/01-why-telar.md#installation) that the configuration imports. Its format is `telar.lock/1` ([schema](../design/telar.lock.v1.schema.json)). The team commits it.

```json
{"format":"telar.lock/1","imports":[{"source":"./installation.ts","sha256":"<64 hex>"}]}
```

## What it pins

An entry pins a module that exports `declare`, which makes it an [installation](../learn/01-why-telar.md#installation). A local path or a GitHub release is pinned the same way. `telar` finds `declare` by parsing the module, so a configuration that reaches an installation through a re-export still pins the module that declares it.

The team's own modules, such as helpers that `telar.config.ts` imports, are not pinned. They live in the team's repository, and Git versions them.

## Which verb writes it

| Verb | Lock |
|---|---|
| [`telar init`](cli.md#telar-init) `<installation>` | Writes the first lock. |
| [`telar update`](cli.md#telar-update) | Pins the installation imports as they are now, prints each `source` with its old and new hash, and rewrites the lock. Entries for modules that are no longer installation imports are dropped. |
| Every other verb that loads the configuration ([`check`](cli.md#telar-check), [`test`](cli.md#telar-test), [`host`](cli.md#telar-host), [`query`](cli.md#telar-query)) | Verifies the lock and never writes it. |

When the installation imports no longer match the lock, [`telar check`](cli.md#telar-check) refuses with `LOCK_STALE`. Run [`telar update`](cli.md#telar-update), review the hashes it prints, then run `telar check`.

For open-[case](../learn/01-why-telar.md#case) compatibility, version-delta previews in [`telar check`](cli.md#telar-check), and automatic reload and adoption in [`telar host`](cli.md#telar-host) against an existing [trail](../learn/01-why-telar.md#trail), see [Live reload and auto-adoption](host.md#live-reload-and-auto-adoption).

An older lock can hold entries for modules that this scope no longer pins. Until `telar update` drops them, a module that still has an entry is checked against it when `telar` loads it, and `telar check` refuses with `LOCK_STALE`.
