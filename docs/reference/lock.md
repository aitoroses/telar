# The lock

`telar.lock` sits beside `telar.config.ts` and pins, by SHA-256, the installations that the configuration imports. Its format is `telar.lock/1` ([schema](../design/telar.lock.v1.schema.json)). The team commits it.

```json
{"format":"telar.lock/1","imports":[{"source":"./installation.ts","sha256":"<64 hex>"}]}
```

## What it pins

An entry pins a module that exports `declare`, which makes it an installation. A local path or a GitHub release is pinned the same way. telar finds `declare` by parsing the module, so a configuration that reaches an installation through a re-export still pins the module that declares it.

The team's own modules, such as helpers that `telar.config.ts` imports, are not pinned. They live in the team's repository, and Git versions them.

## Which verb writes it

| Verb | Lock |
|---|---|
| `telar init <installation>` | Writes the first lock. |
| `telar update` | Pins the installation imports as they are now, prints each `source` with its old and new hash, and rewrites the lock. Entries for modules that are no longer installation imports are dropped. |
| Every other verb that loads the configuration (`check`, `test`, `adopt`, `host`, `query`) | Verifies the lock and never writes it. |

When the installation imports no longer match the lock, `telar check` refuses with `LOCK_STALE`. Run `telar update`, review the hashes it prints, then run `telar check`.

When the locked installation's `cases` hash differs from the version adopted on the trail, `telar host` refuses before opening any case with `ADOPT_NEEDED` and the fix `run telar adopt`.

An older lock can hold entries for modules that this scope no longer pins. Until `telar update` drops them, a module that still has an entry is checked against it when telar loads it, and `telar check` refuses with `LOCK_STALE`.
