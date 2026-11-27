# Milestone A Design — telar

Design documents for Milestone A (tracer bullet) in the `telar` Rust workspace. Each document defines the data shapes, module seams, wire contracts, test scenarios, exclusions, and resolved decisions before production code is written.

## Documents

- [T2: Minimal engine running `telar.scenario/1`](t2-minimal-engine.md) — pure core state machine, versioned `telar.spec/1` admission and runtime schema validation, append-only SQLite trail with durable `spec_artifacts` (`telar-store`), grant-bound `FilesPower::open_sqlite` / `ProcessPower` (`telar-powers`), single `telar` CLI binary (`telar-cli`), and mandatory end-of-run replay.
- [T5a: Engine support for the tracer bullet](t5a-engine.md) — authenticated seats, unforgeable authorization (`authorizedRoles` + `delegatedWhenAway`), `telar-std::brief::Brief`, debts, scoped routing, `record-data`, `open-child`, `emit-message`, `children(condition: "ended", allowEmpty)`, cascading parent cancellation, runtime bound-limit resolution, and predecessor views.
- [`telar.spec/1` JSON Schema](telar.spec.v1.schema.json) — Draft 2020-12 wire contract shared by authoring compilers and `telar` engines.
- [`telar.scenario/1` JSON Schema](telar.scenario.v1.schema.json) — Draft 2020-12 scenario wire schema referencing `telar.spec.v1.schema.json` with mandatory replay.
- [Example T2 spec](examples/t2-gated-check.spec.json) and [Example T2 scenario](examples/t2-gated-check.scenario.json) — self-contained check-gated fixture exercising runtime schema rejection, check matching, clock advance, cancellation, and mandatory SQLite replay.
- [Shared `telar.spec/1` canonical vectors](examples/t2-spec-vectors.json) — verified 64-hex SHA-256 hash vectors (base, roster-only change, bound 50 vs bound 10) and runtime data validation vectors consumed by both Rust and TypeScript tests.

## Companion Guild Designs

Milestone A tickets T3–T5 live in `telar-guild` under `docs/design/`:

- **T3**: Scenario authoring kit (TypeScript builder, templates, generators, `telar.spec/1` compiler, pinned `telar` binary invocation, milestone story coverage check).
- **T4**: Configuration (`telar-guild-config` schema, CI declarations, derived `evaluateMeasure`, composable project kinds, specificity resolution, stdio v1 config plugin runner contract).
- **T5**: Tracer bullet (depends on T5a; `conversation` -> child `outcome` -> `closed`, unforgeable seat-derived authority, `telar-std` Brief, Stories 1–7 passing in pinned `telar scenario run`).

## Cold Review Findings Addressed (`telar`)

| Finding | What changed | Where |
|---|---|---|
| F1 | Added full T5a engine design enumerating every input, need, effect, binding, authorization, and replay fact for Stories 1–7 so T5 passes in Rust without `--allow-unsupported`. | [t5a-engine.md](t5a-engine.md) |
| F2 | Derived caller role and authorization strictly from authenticated `SeatId`; added `authorizedRoles` and `delegatedWhenAway` in `telar.spec/1` and `role-availability` + `bind-seat`/`close-seat` core inputs. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t5a-engine.md](t5a-engine.md) |
| F3 | Published complete `telar.spec/1` JSON Schema referenced by `telar.scenario/1`, retained `schemas` / `data_schema` / `check.input_schema` at runtime, and added shared valid/invalid + canonical SHA-256 hash vectors. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md), [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
| F4 | Added append-only `spec_artifacts` table with FK from `facts.spec_version`, SHA-256 verification on write/read, atomic `append_batch`, fresh-process restart replay without inline spec, and semantic `ImpossibleTransition` rejection. | [t2-minimal-engine.md](t2-minimal-engine.md) §§2–5 |
| F5 | Defined stdio v1 NDJSON plugin hook (`telar scenario run --plugin <ns>=<cmd>`) mediated by `telar-powers::process` with `Fact::ExtensionObserved` for plugin-free replay. | [t2-minimal-engine.md](t2-minimal-engine.md) §§3–4, §7 |
| F6 | Specified single `telar` binary (`crates/telar-cli`) with `telar check scenario` and `telar scenario run` over one `telar-scenario` loader, exiting non-zero (`2`) on `UNSUPPORTED` by default. | [t2-minimal-engine.md](t2-minimal-engine.md) §§3–5 |
| F7 | Moved file-backed SQLite open, WAL/SHM/journal sidecar checks, `SQLITE_OPEN_NOFOLLOW`, and `ATTACH` prevention into `telar-powers::files::FilesPower::open_sqlite -> GrantedSqlite`; scenario/spec reads go through `FilesPower::read_to_string`; in-memory stays grant-free. | [t2-minimal-engine.md](t2-minimal-engine.md) §3, §5 |
| F8 | Scoped T2 bound proof to static cycle admission; specified runtime bound-limit debt (`onLimit`), `children(condition: "ended", allowEmpty)`, `Fact::ChildEnded`, and atomic cascading parent cancellation in T5a. | [t2-minimal-engine.md](t2-minimal-engine.md) §5, [t5a-engine.md](t5a-engine.md) §§3–5 |
| F9 | Restricted `roster` in `telar.spec/1` to live operational bindings (`seating`, `caps`, `spendCapUsd`, `grants`); kept all bounds in `cases` and published paired SHA-256 vectors proving model change preserves `casesHash` while bound `50 -> 10` changes `casesHash`. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
| F12 | Added `bind-seat`/`close-seat` inputs, `predecessorField` + `includePredecessor` lineage views, scoped seat routing (`seatDebts`), and `expect.views` assertions in schema and T5a. | [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t5a-engine.md](t5a-engine.md) §§3, 5 |
| F13 | Enabled `PRAGMA recursive_triggers = ON;` on every SQLite connection, declared `id TEXT NOT NULL UNIQUE ON CONFLICT ABORT`, kept writes strictly `INSERT INTO`, and added `INSERT OR REPLACE` abort test. | [t2-minimal-engine.md](t2-minimal-engine.md) §3, §5 |
| F14 | Removed `replay` opt-out toggle from `telar.scenario/1` and replaced `Passed { replay_ok }` with `Passed { steps_run }` + dedicated `ScenarioOutcome::ReplayMismatch { diffs }`. | [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §2, §4 |
| F15 | Assigned `Brief` and `StdTypedRef` to `telar-std::brief` with `recommendation.optionId ∈ options[*].id` checked via `TypeSchema::StdRef(BriefV1)`; kept message `ack` as extensible `{ kind: "none" }`. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t5a-engine.md](t5a-engine.md) §3, §5 |
