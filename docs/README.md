# telar documentation

## Quick starts

Pick your mode to reach working code without reading concepts first.

- [Run an installation](quickstart/run-an-installation.md) — adopt a published installation, check its lock, and run a host pass.
- [Drive telar](quickstart/drive-telar.md) — enable shell completion, inspect status and cases, watch live trail updates, and query declared views.
- [Build an installation](quickstart/build-an-installation.md) — write a protocol and scenario on `telar/spec` and `telar/scenario`, run `telar test`, and build a bundle.
- [Work as a seat](quickstart/work-as-a-seat.md) — inspect debts, read messages, draft an answer, check it, and submit it.

## Learn

Read in order. Each page introduces concepts using only concepts from earlier pages.

- [01. Why telar](learn/01-why-telar.md) — installations, trails, cases, protocols, and steps.
- [02. Protocols and needs](learn/02-protocols-and-needs.md) — schemas, contracts, roles, classes, needs, effects, actions, bounds, and refs.
- [03. Roles, seats, and views](learn/03-roles-seats-and-views.md) — seats, debts, views, messages, acknowledgments, and send hooks.
- [04. World and powers](learn/04-world-and-powers.md) — world, powers and grants, observers, evaluators, sources, runners, revert, and release.
- [05. Versions and queries](learn/05-versions-and-queries.md) — instances, Home Repos, granted roots, versions, migrations, adoption, queries, and scenarios.
- [06. Standard patterns](learn/06-std-patterns.md) — verdicts, readings, judgments, briefs, plans, and Git workspaces.

## Guides

Step-by-step guides for extending an installation.

- [Write an action](guides/write-an-action.md)
- [Write an evaluator](guides/write-an-evaluator.md)
- [Write an observer](guides/write-an-observer.md)
- [Write a source](guides/write-a-source.md)
- [Write a seat runner](guides/write-a-runner.md)
- [Declare and test a query](guides/declare-a-query.md)
- [Give a seat a Git workspace](guides/give-a-seat-a-git-workspace.md)
- [Diagnose a slow check](guides/diagnose-a-slow-check.md)

## Reference

Contracts and CLI surfaces for operating and extending telar.

- [CLI](reference/cli.md)
- [Build](reference/build.md)
- [Contract checks](reference/contract.md)
- [Spec core](reference/spec-core.md)
- [Spec schema and values](reference/spec-schema.md)
- [Spec types](reference/spec-types.md)
- [Spec wire types](reference/spec-wire-types.md)
- [Standard library values](reference/std.md)
- [Standard library types](reference/std-types.md)
- [Scenario values](reference/scenario.md)
- [Scenario types](reference/scenario-types.md)
- [Running the host](reference/host.md)
- [The lock](reference/lock.md)
- [Trail](reference/trail.md)
- [Actions](reference/actions.md)
- [Evaluators](reference/evaluators.md)
- [Upcasters](reference/upcasters.md)
- [Observers](reference/observers.md)
- [Sources](reference/sources.md)
- [Seat runners](reference/runners.md)
- [Queries](reference/queries.md)
- [Git workspaces](reference/git-workspace.md)

## Foundations

- [Glossary](../GLOSSARY.md) — exact core, standard, and binary terms.
- [Structure](structure.md) — structural rules A1 to A7.
- [Architecture decision records](adr/) — binding decisions for the engine and CLI.
