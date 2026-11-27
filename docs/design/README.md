# Milestone A Design — telar

Design documents for Milestone A (tracer bullet) in the `telar` Rust workspace. Each document defines the data shapes, module seams, wire contracts, test scenarios, exclusions, and open questions before production code is written.

## Documents

- [T2: Minimal engine running `telar.scenario/1`](t2-minimal-engine.md) — pure core state machine, append-only SQLite trail (`telar-store`), checked `Stored*` boundary (A7), and the `telar-scenario` runner.
- [`telar.scenario/1` JSON Schema](telar.scenario.v1.schema.json) — Draft 2020-12 wire schema shared by every `telar` engine and every installation authoring kit.
- [Example T2 scenario](examples/t2-gated-check.scenario.json) — self-contained check-gated scenario that T2 must pass, including end-of-run SQLite replay.

## Companion guild designs

Milestone A tickets T3–T5 live in `telar-guild` under `docs/design/`:

- **T3**: Scenario authoring kit (TypeScript builder, templates, generators, `telar.spec/1` compiler, `telar check scenario`, story coverage check).
- **T4**: Configuration (`telar-guild-config` schema, composable project kinds, specificity resolution, field-by-field validator, `n/a` never zero).
- **T5**: Tracer bullet (`conversation` -> child `outcome` -> `closed`, messages, debts, answers, roles, scripted seats).
