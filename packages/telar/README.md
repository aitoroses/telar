# `@aitoroses/telar`

Typed TypeScript SDK for authoring `telar` installations (`telar/spec`, `telar/std`, `telar/scenario`, `telar/contract`, and `telar/build`). Zero runtime dependencies, zero `node:*` imports in the QuickJS entry points, type-checked by `tsrs`.

## Install

Install `@aitoroses/telar` under the alias `telar`, pinned to the version of your `telar` binary, so every `telar/*` import resolves:

```sh
pnpm add -D telar@npm:@aitoroses/telar@<version>
```

> Note for repositories using `oxlint` with `unicorn`: disable `"unicorn/no-thenable": "off"` so steps can write `then: [...]` without `[THEN]` shims (`then` is an array of effects, not a Promise).

## Documentation

Canonical documentation lives in [docs/README.md](../../docs/README.md):

- [Quick starts](../../docs/README.md#quick-starts) — adopt an installation, build an installation, or work as a seat.
- [Learn](../../docs/README.md#learn) — core concepts in reading order, including [Standard patterns](../../docs/learn/06-std-patterns.md).
- [Guides](../../docs/README.md#guides) — step-by-step guides for actions, evaluators, observers, sources, runners, queries, and Git workspaces.
- [Reference](../../docs/README.md#reference) — full API and CLI contracts:
  - `telar/spec`: [Spec core](../../docs/reference/spec-core.md), [Spec schema and values](../../docs/reference/spec-schema.md), [Spec types](../../docs/reference/spec-types.md), [Spec wire types](../../docs/reference/spec-wire-types.md)
  - `telar/std`: [Standard library values](../../docs/reference/std.md), [Standard library types](../../docs/reference/std-types.md)
  - `telar/scenario`: [Scenario values](../../docs/reference/scenario.md), [Scenario types](../../docs/reference/scenario-types.md)
  - `telar/contract`: [Contract checks](../../docs/reference/contract.md)
  - `telar/build`: [Build](../../docs/reference/build.md)
