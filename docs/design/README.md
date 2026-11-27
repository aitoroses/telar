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
| F3 | Adopted exact RFC 8785 (JCS) canonical byte rules (ECMAScript number spelling, control escapes, raw UTF-8 non-ASCII), cut `pattern` from profile `m1`, and added non-ASCII/escape/numeric/raw-normalization/rejected-pattern vectors. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §§2, 4, [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
| F4 | Added append-only `spec_artifacts` table with FK from `facts.spec_version`, SHA-256 verification, pinned-version check on every case fact (`PinnedVersionMismatch`), and a two-artifact restart test. | [t2-minimal-engine.md](t2-minimal-engine.md) §§2–5 |
| F5 | Removed T4 stdio plugin hook from T2 scope (belongs to T4 engine slice, build log L28); T2 reports namespaced inputs `UNSUPPORTED`. | [t2-minimal-engine.md](t2-minimal-engine.md) §§3, 6 |
| F6 | Specified single `telar` binary (`crates/telar-cli`) with `telar check scenario` and `telar scenario run` over one `telar-scenario` loader, exiting non-zero (`2`) on `UNSUPPORTED` by default. | [t2-minimal-engine.md](t2-minimal-engine.md) §§3–5 |
| F7 | Moved file-backed SQLite open, WAL/SHM/journal sidecar checks, `SQLITE_OPEN_NOFOLLOW`, and `ATTACH` prevention into `telar-powers::files::FilesPower::open_sqlite -> GrantedSqlite`; scenario/spec reads go through `FilesPower::read_to_string`; in-memory stays grant-free. | [t2-minimal-engine.md](t2-minimal-engine.md) §3, §5 |
| F8 | Scoped T2 bound proof to static cycle admission; specified runtime bound-limit debt (`onLimit`), `children(condition: "ended", allowEmpty)`, `Fact::ChildEnded`, and atomic cascading parent cancellation in T5a. | [t2-minimal-engine.md](t2-minimal-engine.md) §5, [t5a-engine.md](t5a-engine.md) §§3–5 |
| F9 | Restricted `roster` in `telar.spec/1` to live operational bindings (`seating`, `caps`, `spendCapUsd`, `grants`); kept all bounds in `cases` and published paired SHA-256 vectors proving model change preserves `casesHash` while bound `50 -> 10` changes `casesHash`. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
| F12 | Added `bind-seat`/`close-seat` inputs, `predecessorField` + `includePredecessor` lineage views, scoped seat routing (`seatDebts`), and `expect.views` assertions in schema and T5a. | [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t5a-engine.md](t5a-engine.md) §§3, 5 |
| F13 | Enabled `PRAGMA recursive_triggers = ON;` on every SQLite connection, declared `id TEXT NOT NULL UNIQUE ON CONFLICT ABORT`, kept writes strictly `INSERT INTO`, and added `INSERT OR REPLACE` abort test. | [t2-minimal-engine.md](t2-minimal-engine.md) §3, §5 |
| F14 | Removed `replay` opt-out toggle from `telar.scenario/1` and replaced `Passed { replay_ok }` with `Passed { steps_run }` + dedicated `ScenarioOutcome::ReplayMismatch { diffs }`. | [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §2, §4 |
| F15 | Replaced core-hardcoded std schema ref with generic `validator` ID seam on `TypeSchema::Struct` supplied by `telar-std` at runner boundary; kept message `ack` as extensible `{ kind: "none" }`. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §2, [t5a-engine.md](t5a-engine.md) §3 |
| F18 | Added `batch_id` column and atomic-batch replay verifying required transition evidence (`CheckObserved`, etc.) strictly from recorded observations without re-running external checks (`UnjustifiedTransition`). | [t2-minimal-engine.md](t2-minimal-engine.md) §§2–3, 5 |
| F20 | Named admission profile `m1` with additive growth rules, admitted decided `actionDecl` fields (`class`, `revert`, `release`) as `UNSUPPORTED` in T2, and added per-protocol `roleViews` overriding installation defaults. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §§1–2, 4–5, [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
