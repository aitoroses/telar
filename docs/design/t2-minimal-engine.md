# T2 Design: Minimal Engine Running `telar.scenario/1`

## 1. Goal and Binding Decisions

Build the smallest `telar` engine in Rust that persists an append-only SQLite trail, runs cases with states and steps whose needs are checks, replays any persisted trail identically without calling external effects, and executes `telar.scenario/1` scenarios while failing loudly on invalid schemas or unsupported features.

Binding decisions implemented:

- **Core vocabulary only (A1)**: `telar-proto#3`, `GLOSSARY.md` Core, `docs/structure.md#a1`. `telar-core` contains no installation words.
- **Spec as data (`telar.spec/1`)**: `telar-proto#6`, `telar-proto#18`. Everything refers by name, with content-addressed two-part version hashes (`cases`, `roster`) and schemas in data; no numeric protocol versions or `retired` lists.
- **Pure, synchronous core (A2)**: `telar-proto#25`, `telar-proto#27`, `docs/structure.md#a2`. `telar-core` uses no OS I/O, clocks, threads, or async runtime.
- **Four powers isolated behind grants (A3)**: `telar-proto#5`, `telar-proto#27`, `docs/structure.md#a3`. OS files and wall clocks live only in `telar-powers`.
- **One-way crate DAG and single module surface (A4, A5, A6)**: `telar-proto#25`, `telar-proto#26`, `telar-proto#27`, `docs/structure.md#a4`–`#a6`. `telar-core` has five modules (`case`, `protocol`, `seat`, `trail`, `world`), each with private `mod lib;` and `pub use` in `<module>/mod.rs`; QuickJS stays in `telar-js`.
- **Checked trail trust boundary (A7)**: `telar-proto#27`, `docs/structure.md#a7`. Live trail types never derive `Deserialize`; `StoredEntry::check` validates every record read from SQLite.
- **Append-only SQLite trail with typed facts and provenance**: `telar-proto#4`, `telar-proto#29` decisions 14, 36, 77, `telar-proto#30`, `telar-guild` ADR 0014, ADR 0016. Every fact carries its UTC timestamp (`at_ms`), `spec_version`, and provenance (`source`, `ref`, `method`).
- **Executable conformance (`telar.scenario/1`)**: `telar-proto#16` resolution, `telar-proto#29` decisions 71, 75, 81. Core inputs use core words only; installation inputs are namespaced; replay runs automatically; unimplemented features report `UNSUPPORTED` honestly and never `PASSED`.

## 2. Data Shapes

Every identifier is a private-field branded newtype with a checked constructor (`NonEmptyId`: non-empty, trimmed, no control characters) so a `CaseId` can never be passed where a `StateName` or `CheckId` is expected. Production code respects workspace lints (no `unwrap`, `expect`, `panic`, indexing, `as`, or wildcard enum arms).

### Branded Identifiers (`telar_core::protocol` and `telar_core::trail`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaseId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoleName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClassName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FactId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CasesHash(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RosterHash(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimestampMs(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(u64);
```

### Protocol and Spec Shapes (`telar_core::protocol`)

Raw deserialization lives on `StoredInstallationSpec` (`Deserialize`). `StoredInstallationSpec::admit(self) -> Result<InstallationSpec, Vec<SpecProblem>>` validates format (`"telar.spec/1"`), state existence (`start` in `states`, every `final` in `states`, every step `from`/`to` in `states`), no outgoing transitions from final states, reachability and dead-ends, bounded loops, and check/schema references, then computes content hashes (`CasesHash`, `RosterHash`).

```rust
pub type DataMap = BTreeMap<String, serde_json::Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecVersion {
    cases: CasesHash,
    roster: RosterHash,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallationSpec {
    name: String,
    version: SpecVersion,
    root: ProtocolName,
    protocols: BTreeMap<ProtocolName, ProtocolSpec>,
    checks: BTreeMap<CheckId, CheckDecl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolSpec {
    name: ProtocolName,
    states: Vec<StateName>,
    start: StateName,
    final_states: BTreeSet<StateName>,
    steps: Vec<StepSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepSpec {
    from: StateName,
    to: StateName,
    needs: Vec<NeedSpec>,
    bound: Option<BoundSpec>,
    optional: bool,
    unsupported_effects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundSpec {
    max_rounds: NonZeroU32,
    on_limit: RoleName,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ArgValue {
    Field(String),
    Literal(serde_json::Value),
}

#[derive(Debug, Clone, PartialEq)]
pub enum NeedSpec {
    Check {
        check: CheckId,
        args: BTreeMap<String, ArgValue>,
    },
    Any {
        of: Vec<NeedSpec>,
    },
    Unsupported {
        kind: String,
    },
}
```

Keeping `NeedSpec::Unsupported { kind }` and `StepSpec.unsupported_effects` lets T2 parse any valid `telar.spec/1` file (including T5's guild specs) while guaranteeing that T2's capability preflight rejects unimplemented features loudly instead of misinterpreting them.

### Case State Machine (`telar_core::case`)

Separate "entered a final state" from "closed" via `CasePhase` so future action returns on final-state transitions can never be dropped (fixing the final-state drop defect identified in `telar-proto#20` and `#25`).

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasePhase {
    Open,
    FinalPendingEffects,
    Closed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaseSnapshot {
    id: CaseId,
    protocol: ProtocolName,
    spec_version: CasesHash,
    state: StateName,
    phase: CasePhase,
    data: DataMap,
    visit: u64,
    rounds: BTreeMap<StepKey, u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AwaitedCheck {
    check: CheckId,
    args: DataMap,
}
```

### Trail Shapes with A7 Checked Boundary (`telar_core::trail`)

Only `StoredEntry` derives `Deserialize` (satisfying `rules/a7.yml`). `Entry` keeps private fields and is constructed exclusively by `StoredEntry::check(self)` or trusted `telar_core::case` constructors.

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProvenance {
    pub source: String,
    pub r#ref: Option<String>,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredEntry {
    pub seq: Option<u64>,
    pub id: String,
    pub at_ms: i64,
    pub spec_version: String,
    pub case_id: Option<String>,
    pub provenance: StoredProvenance,
    pub kind: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    source: String,
    external_ref: Option<String>,
    method: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    seq: Option<Seq>,
    id: FactId,
    at: TimestampMs,
    spec_version: CasesHash,
    provenance: Provenance,
    fact: Fact,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fact {
    CaseOpened {
        case_id: CaseId,
        protocol: ProtocolName,
        data: DataMap,
    },
    CheckObserved {
        case_id: CaseId,
        check: CheckId,
        args: DataMap,
        ok: bool,
        hint: Option<String>,
    },
    StepTaken {
        case_id: CaseId,
        from: StateName,
        to: StateName,
        visit: u64,
    },
    CaseClosed {
        case_id: CaseId,
        state: StateName,
    },
    CaseCancelled {
        case_id: CaseId,
        reason: String,
    },
}

pub trait TrailStore {
    fn append(&mut self, entry: &Entry) -> Result<Seq, StoreError>;
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}
```

### World Ports (`telar_core::world`)

```rust
pub trait Clock {
    fn now_utc_ms(&self) -> TimestampMs;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualClock {
    now: TimestampMs,
}
```

`ManualClock` is pure data in `telar_core::world` (zero `std::time` calls), mutated only via `set(TimestampMs)` and `advance_ms(u64)`.

### Scenario Runner Shapes (`telar-scenario`)

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioOutcome {
    Passed { steps_run: usize, replay_ok: bool },
    Failed { failures: Vec<ScenarioFailure> },
    Unsupported { reasons: Vec<UnsupportedFeature> },
    Invalid { errors: Vec<ValidationIssue> },
}
```

## 3. Module and Crate Map

```text
telar/crates/
├── telar-core/               # Pure, synchronous (A1, A2, A5, A6, A7)
│   └── src/
│       ├── protocol/         # mod.rs + lib/: branded IDs, telar.spec/1 parser, graph check, content hash
│       ├── trail/            # mod.rs + lib/: StoredEntry -> Entry (A7), Fact, Provenance, TrailStore port
│       ├── world/            # mod.rs + lib/: PowerKind, Grant, GrantIssuer, Clock trait, ManualClock
│       ├── seat/             # mod.rs + lib/: SeatId / ViewPolicy placeholders (populated in T5+)
│       └── case/             # mod.rs + lib/: CaseMachine, CasePhase, Engine (open, observe_check, cancel, awaited, replay)
├── telar-powers/             # Only crate touching OS powers (A3)
│   └── src/
│       ├── clock/            # ClockPower implementing telar_core::world::Clock (SystemTime lives only here)
│       ├── files/            # FilesPower: root-scoped path validation + parent dir creation (std::fs lives only here)
│       ├── network/          # skeleton (unchanged in T2)
│       └── process/          # skeleton (unchanged in T2)
├── telar-store/              # NEW: SQLite TrailStore adapter (rusqlite bundled)
│   └── src/
│       ├── lib.rs            # pub mod sqlite;
│       └── sqlite/           # mod.rs + lib/: SqliteTrailStore (in-memory & FilesPower-gated file open)
├── telar-scenario/           # NEW: telar.scenario/1 schema validator, preflight checker, runner lib + CLI
│   └── src/
│       ├── lib.rs            # pub mod schema; pub mod matcher; pub mod runner;
│       ├── main.rs           # `telar-scenario <file-or-dir> [--strict]`
│       ├── schema/           # mod.rs + lib/: ScenarioV1 deserialization + structural validator
│       ├── matcher/          # mod.rs + lib/: $alias / $data(a.f) substitution, exact & subset matchers
│       └── runner/           # mod.rs + lib/: feature preflight, step executor, SQLite replay verifier
├── telar-std/                # Unchanged skeletons in T2
└── telar-js/                 # Unchanged empty crate in T2 (A6)
```

### Dependency Direction (A4)

```text
telar-core
  ├── telar-powers (depends on: telar-core)
  ├── telar-store  (depends on: telar-core, telar-powers, rusqlite, serde_json, thiserror)
  ├── telar-std    (depends on: telar-core)
  └── telar-js     (depends on: telar-core)

telar-scenario (depends on: telar-core, telar-store, serde, serde_json, thiserror)
```

Update `[workspace.metadata.dependencies]` in `Cargo.toml` to allow `serde_json` on `telar-core` (pure JSON value representation, zero I/O) plus the two new crates `telar-store` and `telar-scenario`.

### Where SQLite and the Clock Live Without Breaking A2 or A3

1. **Clock**:
   - `telar-core::world::Clock` is a pure trait returning `TimestampMs(i64)`. `telar-core` never imports `std::time`, `SystemTime`, or `Instant` (A2 holds).
   - Live wall clock reads live exclusively in `telar-powers::clock::ClockPower`, constructible only from a `Grant` for `PowerKind::Clock` (A3 holds).
   - `telar-scenario` drives `Engine` with `ManualClock`, initialized from `world.clockStart` and moved only by `clock` steps.
2. **SQLite**:
   - `telar-core::trail::TrailStore` is a pure trait returning `Vec<StoredEntry>` on read (A2 and A7 hold).
   - `SqliteTrailStore` lives in `telar-store` using `rusqlite` (`features = ["bundled"]`). It never imports `std::fs` (A3 holds).
   - `SqliteTrailStore::open_in_memory()` requires no filesystem grant (used in scenarios and tests).
   - `SqliteTrailStore::open_file(path, &FilesPower)` delegates path canonicalization, root check, and parent directory creation to `telar-powers::files::FilesPower` before passing the checked path to `rusqlite::Connection::open` (A3 holds).

### SQLite Schema (`trail.sqlite`)

Designed from T2 to match `telar-guild`'s query layer (`telar-proto#30`, ADR 0014, ADR 0016) with zero future column renames:

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS facts (
  seq          INTEGER PRIMARY KEY AUTOINCREMENT,
  id           TEXT    NOT NULL UNIQUE,
  at_ms        INTEGER NOT NULL,
  kind         TEXT    NOT NULL,
  case_id      TEXT,
  spec_version TEXT    NOT NULL,
  source       TEXT    NOT NULL,
  ref          TEXT,
  method       TEXT    NOT NULL,
  payload      TEXT    NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_facts_case_seq ON facts(case_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_kind_seq ON facts(kind, seq);

CREATE TRIGGER IF NOT EXISTS facts_no_update
BEFORE UPDATE ON facts
BEGIN
  SELECT RAISE(ABORT, 'trail is append-only');
END;

CREATE TRIGGER IF NOT EXISTS facts_no_delete
BEFORE DELETE ON facts
BEGIN
  SELECT RAISE(ABORT, 'trail is append-only');
END;
```

## 4. Contracts Between `telar` and `telar-guild`

1. **`telar.spec/1` (Spec as Data)**: `telar-guild` compiles its TypeScript installation definitions to canonical JSON (`format: "telar.spec/1"`). `telar-core::protocol` admits it, validates the graph, and hashes `cases` and `roster` independently using SHA-256 over canonical sorted-key JSON (16-hex prefix, matching `telar-proto#6`).
2. **`telar.scenario/1` (Scenario as Data)**: Published in [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json) and verified by [examples/t2-gated-check.scenario.json](examples/t2-gated-check.scenario.json).
   - Core inputs: `open`, `world-event` (`check` | `source`), `message`, `answer`, `clock`, `cancel`, `adopt`.
   - Installation inputs: `<namespace>.<name>` (for example, `guild.config-check`), reported `UNSUPPORTED` by pure core runners.
   - Comparison: exact for `states`, `debts`, `world.awaitedChecks`, and end-of-run `replay`; subset + cardinality for `trail` (`contains`, `sequence`, `counts`, `absent`) and `data` (with `{$absent: true}`, `{$contains: "..."}`).
   - Loud failure on unsupported features: before running step 1, `telar-scenario` scans the scenario's spec, inputs, bindings, and expectations. Any valid `telar.scenario/1` construct outside T2's implemented surface (non-check needs, actions, messages, answers, debts, seats, child cases, adoption, namespaced inputs, `expect.extensions`) returns `ScenarioOutcome::Unsupported` listing every missing capability. The CLI prints each reason and exits non-zero when `--strict` is set (and always exits non-zero on `Failed` or `Invalid`).

## 5. Test Seam and T2's First Scenarios

One seam: running `telar.scenario/1` files through `telar-scenario` backed by `SqliteTrailStore`.

1. **`t2/check-gated-release`** ([examples/t2-gated-check.scenario.json](examples/t2-gated-check.scenario.json)): opens a case, ignores mismatched check evidence, advances clock, advances across two check-gated steps into final state, opens and cancels a second case, persists all facts to SQLite, and verifies automatic SQLite replay matches live state and data.
2. **`t2/any-and-reopen-bound`**: step with `any` of two checks plus a bounded cycle (`bound.max = 2`) proving a check-driven loop stops at its bound.
3. **`t2/sqlite-append-only-and-a7`**: integration test verifying SQLite triggers reject `UPDATE`/`DELETE` on `facts`, and corrupted `StoredEntry` rows (empty id, unknown fact kind, bad JSON payload) fail `StoredEntry::check` during replay instead of entering live state.
4. **`t2/loud-unsupported`**: runs a valid `telar.scenario/1` containing `answer`, `message`, and a namespaced `guild.turn-end` input, asserting `ScenarioOutcome::Unsupported` with all three reasons (never `Passed`), and asserting `--strict` exits non-zero.
5. **`t2/invalid-scenario-and-spec`**: runs malformed JSON, missing `format`, unknown state in spec, and unbound `$alias`, asserting `ScenarioOutcome::Invalid` with field paths and non-zero exit.

## 6. What T2 Removes or Keeps Out

Kept strictly out of T2 (do not build early; do not block T5–T18):

- No `telar-js` / QuickJS integration (A6).
- No actions execution, `revert`, or `release` handlers (T2 parses action declarations only to detect them as `Unsupported`).
- No `message`, `answer`, `debt`, `seat`, `view`, `authorization`, or child-case execution (parsed for honest `Unsupported` reporting; implemented in the engine slice supporting T5+).
- No hot `adopt` / `MigrationData` execution.
- No `measures` table yet (only `facts` is created in T2; `measures` joins in the observability slice).
- No `async` or `tokio`.

## 7. Open Questions

1. **Q1 (`telar-store` vs `telar-std::store`):** `telar-proto#4` puts the default local trail store in `std`, whereas putting `rusqlite` (C compilation) in a dedicated `telar-store` crate keeps `telar-std` pure and fast.
   - **Recommendation:** Keep `telar-store` as a sibling crate beside `telar-std` (`telar-core <- telar-store`, `telar-powers <- telar-store`) so `telar-std` stays pure Rust without C SQLite compilation.
2. **Q2 (Default CLI exit code for `UNSUPPORTED` in `telar-scenario`):** `telar-proto#16` recommended a 3-state CI summary where `failed` fails CI and `unsupported` is tracked as a count, while T2 says "Unsupported features fail loudly."
   - **Recommendation:** Print `UNSUPPORTED` with every missing feature reason to stderr by default; exit non-zero on `Invalid` or `Failed`, and exit non-zero on `Unsupported` by default unless `--allow-unsupported` is passed for cross-milestone conformance sweeps.
3. **Q3 (`serde_json` inside `telar-core`):** `telar-core`'s current `[workspace.metadata.dependencies]` allows only `["serde", "thiserror"]`.
   - **Recommendation:** Allow `serde_json` in `[workspace.metadata.dependencies.telar-core].normal` (pure data representation, zero OS I/O, already a workspace dev-dependency) so `DataMap` and canonical hashing do not duplicate a custom JSON AST.
