# T2 Design: Minimal Engine Running `telar.scenario/1`

## 1. Goal and Binding Decisions

Build the smallest `telar` engine in Rust that admits the full versioned `telar.spec/1` wire contract, persists an append-only SQLite trail with its referenced spec artifacts, runs cases with states and steps whose needs are checks, replays any persisted trail independently after restart without calling external effects, and ships one `telar` CLI binary (`telar check scenario`, `telar scenario run`) backed by one shared loader.

Binding decisions implemented:

- **Core vocabulary only (A1)**: `telar-proto#3`, `GLOSSARY.md` Core, `docs/structure.md#a1`. `telar-core` contains no installation words.
- **Spec as data (`telar.spec/1`)**: `telar-proto#6`, `telar-proto#18`, [telar.spec.v1.schema.json](telar.spec.v1.schema.json). Everything refers by name, with content-addressed two-part SHA-256 hashes (`cases`, `roster`) and runtime-retained `TypeSchema` descriptors.
- **Pure, synchronous core (A2)**: `telar-proto#25`, `telar-proto#27`, `docs/structure.md#a2`. `telar-core` uses no OS I/O, clocks, threads, or async runtime.
- **Four powers isolated behind grants (A3)**: `telar-proto#5`, `telar-proto#27`, `docs/structure.md#a3`. OS file reads, file-backed SQLite opens (including WAL/SHM/journal sidecar scope and `ATTACH` prevention), wall clocks, and stdio v1 plugin subprocesses live exclusively in `telar-powers`.
- **One-way crate DAG and single module surface (A4, A5, A6)**: `telar-proto#25`, `telar-proto#26`, `telar-proto#27`, `docs/structure.md#a4`–`#a6`. `telar-core` keeps its five modules (`case`, `protocol`, `seat`, `trail`, `world`), each with private `mod lib;` and `pub use` in `<module>/mod.rs`; `telar-store` is a sibling crate beside `telar-std`; QuickJS stays out of T2 (`telar-js` empty).
- **Checked trail trust boundary (A7)**: `telar-proto#27`, `docs/structure.md#a7`. Live trail types never derive `Deserialize`; `StoredEntry::check` validates every row read from SQLite, and replay rejects semantically impossible state transitions.
- **Append-only SQLite trail with durable spec artifacts and atomic batches**: `telar-proto#4`, `telar-proto#18`, `telar-proto#29` decisions 14, 36, 77, `telar-proto#30`, ADR 0014, ADR 0016.
- **One `telar` binary and loud failure**: `telar-proto#16`, build log L13–L16. `telar scenario run` and `telar check scenario` share one loader; `UNSUPPORTED` exits non-zero by default (`--allow-unsupported` is reserved for explicit cross-milestone sweeps); end-of-run replay is mandatory for every passing scenario.

## 2. Data Shapes

Every identifier is a private-field branded newtype with a checked constructor (`NonEmptyId`: non-empty, trimmed, no control characters). Production code respects workspace lints (no `unwrap`, `expect`, `panic`, indexing, `as`, or wildcard enum arms).

### Branded Identifiers (`telar_core::protocol` and `telar_core::trail`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaseId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StepName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoleName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageKindName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClassName(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FactId(String);

/// Full 64-character lowercase hexadecimal SHA-256 of canonical cases JSON.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CasesHash(String);

/// Full 64-character lowercase hexadecimal SHA-256 of canonical roster JSON.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RosterHash(String);

/// Full 64-character lowercase hexadecimal SHA-256 of canonical full spec JSON.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpecHash(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimestampMs(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(u64);
```

### Runtime-Retained `telar.spec/1` Shapes (`telar_core::protocol`)

Raw deserialization lives strictly on `StoredInstallationSpec` (`Deserialize`), matching [telar.spec.v1.schema.json](telar.spec.v1.schema.json). `StoredInstallationSpec::admit(self) -> Result<InstallationSpec, Vec<SpecProblem>>`:

1. Validates `format == "telar.spec/1"` and all identifier rules.
2. Validates `schemas`: every `ref` targets a declared schema, no cyclic `ref` chains exist, and every `std-ref` names a known standard schema (`telar.std/brief/1`, `telar.std/typed-ref/1`).
3. Validates `classes`, `roles`, `checks`, `actions`, `messages`, and `protocols`:
   - `governedBy` exists in `classes`; every class `authorizedRoles` and `delegatedWhenAway` role exists in `roles`; every `requires` check exists in `checks`.
   - Every check `input`, action `input`/`output`, message `payload`, and protocol `data` exists in `schemas`.
   - Every message `template` is logic-less (`{{field}}` placeholders only, no expressions) and every placeholder exists on its `payload` struct schema.
   - Every protocol `start` and `final` state exists in `states`; no outgoing transition leaves a `final` state; every non-final state is reachable from `start` and can reach a `final` state; every directed cycle passes through at least one step with a `bound` whose `onLimit` role exists in `roles`; every `children` protocol exists in `protocols`; every step `name` is unique within its protocol; every `NeedSpec` and `EffectSpec` reference resolves cleanly.
4. Serializes the canonical JSON of the `cases` part (all top-level keys except `roster`), the `roster` part, and the full spec, and computes `CasesHash`, `RosterHash`, and `SpecHash` (full 64-hex SHA-256).
5. **Retains all runtime descriptors** (`schemas`, `ProtocolSpec.data_schema`, `CheckDecl.input_schema`, `classes`, `roles`, `messages`, `steps`, canonical `cases_json`) without erasing fields needed at runtime or in later slices.

```rust
pub type DataMap = BTreeMap<String, serde_json::Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecVersion {
    spec: SpecHash,
    cases: CasesHash,
    roster: RosterHash,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeSchema {
    String {
        brand: Option<String>,
        non_empty: bool,
        pattern: Option<String>,
    },
    Number {
        brand: Option<String>,
        integer: bool,
        min: Option<f64>,
        max: Option<f64>,
    },
    Boolean {
        brand: Option<String>,
    },
    Literal(LiteralValue),
    Enum {
        values: Vec<String>,
    },
    Array {
        item: Box<TypeSchema>,
        non_empty: bool,
    },
    Struct {
        fields: BTreeMap<String, FieldSchema>,
    },
    Union {
        tag: String,
        variants: BTreeMap<String, TypeSchema>,
    },
    Ref(SchemaName),
    StdRef(StdSchemaId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallationSpec {
    name: String,
    version: SpecVersion,
    canonical_cases_json: String,
    governed_by: ClassName,
    schemas: BTreeMap<SchemaName, TypeSchema>,
    classes: BTreeMap<ClassName, ClassDecl>,
    roles: BTreeMap<RoleName, RoleDecl>,
    checks: BTreeMap<CheckId, CheckDecl>,
    actions: BTreeMap<ActionId, ActionDecl>,
    messages: BTreeMap<MessageKindName, MessageDecl>,
    root: ProtocolName,
    protocols: BTreeMap<ProtocolName, ProtocolSpec>,
    roster: RosterSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolSpec {
    name: ProtocolName,
    states: Vec<StateName>,
    start: StateName,
    final_states: BTreeSet<StateName>,
    data_schema: SchemaName,
    predecessor_field: Option<String>,
    children: BTreeSet<ProtocolName>,
    steps: Vec<StepSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckDecl {
    input_schema: SchemaName,
}
```

Runtime validation (`validate_value(&spec.schemas, &schema, &value)`) runs on every `open` (`data` validated against `protocol.data_schema` with unknown fields rejected), every `world-event` check (`args` validated against `check.input_schema`), and in T5a on every `answer` and `message` payload. Opening a `release` case with `{ "version": 123 }` returns `EngineError::InvalidCaseData { field: "version", ... }` (`code: "INVALID_CASE_DATA"`) and writes zero trail facts.

### Case State Machine (`telar_core::case`)

`CasePhase` separates entering a final state from final closure so action returns on final-state transitions can never be dropped (`telar-proto#20`, `#25`):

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
    rounds: BTreeMap<StepName, u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AwaitedCheck {
    check: CheckId,
    args: DataMap,
}
```

### Trail Shapes with A7 Checked Boundary and Durable Spec Artifacts (`telar_core::trail`)

Only `StoredEntry` and `StoredSpecArtifact` derive `Deserialize` (satisfying `rules/a7.yml`). `Entry` keeps private fields and is constructed exclusively via `StoredEntry::check(self)` or trusted `telar_core::case` constructors.

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSpecArtifact {
    pub cases_hash: String,
    pub canonical_json: String,
    pub stored_at_ms: i64,
}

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

#[derive(Debug, Clone, PartialEq)]
pub enum Fact {
    CaseOpened {
        case_id: CaseId,
        protocol: ProtocolName,
        parent: Option<CaseId>,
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
        step: StepName,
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
    ExtensionObserved {
        namespace: String,
        name: String,
        input_hash: String,
        result: serde_json::Value,
    },
    // Additional T5a variants (SeatBound, SeatClosed, RoleAvailabilityChanged,
    // AnswerRecorded, AuthorizationRecorded, MessageRecorded, CaseDataRecorded,
    // BoundLimitReached, ChildEnded) are specified in t5a-engine.md.
}

pub trait TrailStore {
    /// Persists canonical cases JSON keyed by its verified SHA-256 hash.
    /// Idempotent when identical canonical JSON is already stored; rejects hash mismatch.
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError>;

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError>;

    /// Commits all facts emitted by one input atomically in one transaction.
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError>;

    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}
```

### Independent Restart Replay (`Engine::replay_from_store`)

`Engine::replay_from_store(store: &dyn TrailStore) -> Result<ReplayedWorld, ReplayError>` requires **only the persisted store** — zero inline spec argument:

1. Reads every `StoredSpecArtifact`, verifies `sha256(canonical_json) == cases_hash` (failing with `ReplayError::ArtifactHashMismatch` on tampering), and admits each `cases` artifact via `admit_cases_artifact`.
2. Reads all `StoredEntry` rows in `seq ASC` order and converts each through `StoredEntry::check` (A7).
3. Looks up the admitted `cases` artifact matching `entry.spec_version` (failing with `ReplayError::UnknownSpecVersion` if absent).
4. Applies each fact with **semantic legality validation**:
   - `CaseOpened`: `case_id` must not already exist, `protocol` must exist in the referenced `cases` artifact, and `data` must validate against `protocol.data_schema`.
   - `StepTaken`: `case_id` must exist and be `CasePhase::Open`, `case.state` must equal `fact.from`, `(fact.step, fact.from, fact.to)` must match a declared step in `protocol.steps`, and `fact.visit` must equal `case.visit + 1`. A well-shaped `StepTaken` from an unreached state fails with `ReplayError::ImpossibleTransition`.
   - `CaseClosed`: `case_id` must exist and `fact.state` must be both the case's current state and a declared `final` state.
   - `CaseCancelled`: `case_id` must exist and not already be closed or cancelled.
   - `ExtensionObserved`: records replayed extension result without invoking any external plugin.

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

### Scenario Runner Shapes (`telar-scenario`)

Replay is mandatory for every passing conformance run; a replay mismatch has its own terminal outcome variant and can never be represented as `Passed`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioOutcome {
    Passed { steps_run: usize },
    Failed { failures: Vec<ScenarioFailure> },
    ReplayMismatch { diffs: Vec<ReplayDiff> },
    Unsupported { reasons: Vec<UnsupportedFeature> },
    Invalid { errors: Vec<ValidationIssue> },
}
```

## 3. Module and Crate Map

```text
telar/crates/
├── telar-core/               # Pure, synchronous (A1, A2, A5, A6, A7)
│   └── src/
│       ├── protocol/         # mod.rs + lib/: branded IDs, telar.spec/1 admission, TypeSchema validator, graph check, SHA-256 hashing
│       ├── trail/            # mod.rs + lib/: StoredEntry/StoredSpecArtifact -> Entry (A7), Fact, Provenance, TrailStore port
│       ├── world/            # mod.rs + lib/: PowerKind, Grant, GrantIssuer, Clock trait, ManualClock
│       ├── seat/             # mod.rs + lib/: SeatId, ViewPolicy types (execution added in T5a)
│       └── case/             # mod.rs + lib/: CaseMachine, CasePhase, Engine, semantic ReplayVerifier
├── telar-powers/             # Sole crate touching OS files, SQLite files, wall clock, and subprocesses (A3)
│   └── src/
│       ├── clock/            # ClockPower implementing telar_core::world::Clock
│       ├── files/            # FilesPower: read_to_string + open_sqlite -> GrantedSqlite (sidecar + symlink + ATTACH guarded)
│       ├── process/          # ProcessPower: Grant(PowerKind::Process)-gated stdio v1 NDJSON plugin invocation
│       └── network/          # skeleton (unchanged in T2)
├── telar-store/              # Sibling crate beside telar-std (L13)
│   └── src/
│       ├── lib.rs            # pub mod sqlite;
│       └── sqlite/           # mod.rs + lib/: SqliteTrailStore (open_in_memory & open_granted(GrantedSqlite))
├── telar-std/                # Pure Rust standard shapes (Brief & StdTypedRef in T5a; no C SQLite)
├── telar-scenario/           # Library ONLY: one telar.scenario/1 loader, validator, preflight checker, runner, stdio v1 plugin bridge
│   └── src/
│       ├── lib.rs            # pub mod loader; pub mod matcher; pub mod plugin; pub mod runner;
│       ├── loader/           # mod.rs + lib/: single loader & field-by-field validator (used by both check and run)
│       ├── matcher/          # mod.rs + lib/: $alias substitution, exact & subset matchers
│       ├── plugin/           # mod.rs + lib/: stdio v1 NDJSON request/response codec over ProcessPower
│       └── runner/           # mod.rs + lib/: capability preflight, step executor, mandatory SQLite replay verifier
├── telar-cli/                # Single `telar` binary (L16)
│   └── src/
│       └── main.rs           # `telar check scenario <paths...>` and `telar scenario run <paths...> [--plugin <ns>=<cmd>] [--allow-unsupported]`
└── telar-js/                 # Unchanged empty crate in Milestone A (A6)
```

### Dependency Direction (A4)

```text
telar-core (deps: serde, serde_json, sha2, thiserror)
  ├── telar-powers (deps: telar-core, rusqlite [bundled], thiserror)
  ├── telar-std    (deps: telar-core, serde, thiserror)
  ├── telar-store  (deps: telar-core, telar-powers, rusqlite [bundled], serde_json, sha2, thiserror)
  └── telar-js     (deps: telar-core)

telar-scenario (deps: telar-core, telar-std, telar-powers, telar-store, serde, serde_json, sha2, thiserror)
telar-cli      (deps: telar-core, telar-powers, telar-store, telar-scenario)
```

Update `[workspace.metadata.dependencies]` in `Cargo.toml` to allow `serde_json` and `sha2` on `telar-core` (both pure data/hashing with zero OS I/O), `rusqlite` on `telar-powers` and `telar-store`, plus entries for `telar-store`, `telar-scenario`, and `telar-cli`.

### Enforcing A3 Across Files, SQLite Sidecars, Clock, and Plugins (F7)

1. **Scenario and relative spec reads**: `telar-cli` mints a `Grant(PowerKind::Files { root })` for the scenario workspace root and passes `&FilesPower` to `telar_scenario::loader`. Every scenario JSON file and every relative `spec: "./..."` or `config: "./..."` file is read via `FilesPower::read_to_string`, which canonicalizes the path inside `root` and refuses symlinks or traversal escaping `root`. Neither `telar-scenario` nor `telar-cli` imports `std::fs`.
2. **File-backed SQLite (`FilesPower::open_sqlite`)**:
   - `telar-powers::files::FilesPower::open_sqlite(&self, relative_path: &str) -> Result<GrantedSqlite, FilesError>` owns ALL filesystem aspects of SQLite:
     - Rejects absolute paths, `..` segments, and symlinks along any ancestor or target path.
     - Creates missing parent directories strictly inside the granted root.
     - Checks the target file AND its SQLite sidecar paths (`<file>-wal`, `<file>-shm`, `<file>-journal`) to ensure none is a symlink escaping the granted root.
     - Opens SQLite with `SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOFOLLOW`.
     - Disables `SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE` / `SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE` and installs an authorizer rejecting `ATTACH` and `DETACH`, so SQL statements can never reach paths outside the granted directory.
     - Sets `PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA recursive_triggers = ON;` immediately on open.
     - Returns `GrantedSqlite` exposing only narrow database operations (`execute_batch`, `with_immediate_tx`, `query_rows`) — never a checked `PathBuf` as permission.
3. **In-memory SQLite**: `SqliteTrailStore::open_in_memory()` opens `rusqlite::Connection::open_in_memory()` directly inside `telar-store` with zero filesystem access and no `FilesPower` grant, applying `PRAGMA foreign_keys = ON; PRAGMA recursive_triggers = ON;`.
4. **Stdio v1 plugins (`ProcessPower`)**: `telar-cli` mints an explicit `Grant(PowerKind::Process { allowed_commands })` strictly for `--plugin <ns>=<cmd>` flags supplied by the caller and hands `&ProcessPower` to `telar-scenario`. No other crate spawns processes.
5. **Clock**: Live wall-clock reads live solely in `telar-powers::clock::ClockPower`; scenarios drive `Engine` with pure `telar_core::world::ManualClock`.

### SQLite Schema (`trail.sqlite`) — Hardened Append-Only + Durable Spec Artifacts (F4, F13)

Applied on every connection (`open_in_memory` and `open_granted`):

```sql
PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON;
-- File-backed connections opened via FilesPower::open_sqlite also set:
-- PRAGMA journal_mode = WAL;
-- PRAGMA synchronous = FULL;

CREATE TABLE IF NOT EXISTS spec_artifacts (
  cases_hash     TEXT    PRIMARY KEY NOT NULL,
  canonical_json TEXT    NOT NULL,
  stored_at_ms   INTEGER NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_update
BEFORE UPDATE ON spec_artifacts
BEGIN
  SELECT RAISE(ABORT, 'spec_artifacts is append-only');
END;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_delete
BEFORE DELETE ON spec_artifacts
BEGIN
  SELECT RAISE(ABORT, 'spec_artifacts is append-only');
END;

CREATE TABLE IF NOT EXISTS facts (
  seq          INTEGER PRIMARY KEY AUTOINCREMENT,
  id           TEXT    NOT NULL UNIQUE ON CONFLICT ABORT,
  at_ms        INTEGER NOT NULL,
  kind         TEXT    NOT NULL,
  case_id      TEXT,
  spec_version TEXT    NOT NULL REFERENCES spec_artifacts(cases_hash),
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

Why this closes F13 completely:

- `PRAGMA recursive_triggers = ON;` ensures SQLite fires `facts_no_delete` even on `INSERT OR REPLACE`.
- `id TEXT NOT NULL UNIQUE ON CONFLICT ABORT` aborts duplicate IDs before conflict replacement.
- `SqliteTrailStore::append_batch` exclusively executes `INSERT INTO facts (...)` inside `BEGIN IMMEDIATE ... COMMIT` (never `OR REPLACE`).

## 4. Contracts Between `telar` and `telar-guild`

1. **`telar.spec/1` wire contract and shared test vectors (F3, F9)**:
   - Published in [telar.spec.v1.schema.json](telar.spec.v1.schema.json).
   - Shared fixture [examples/t2-gated-check.spec.json](examples/t2-gated-check.spec.json) and canonical vector file [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) are consumed by BOTH `telar` (Rust tests) and `telar-guild` (TypeScript compiler tests).
   - Canonical JSON rule: UTF-8 JSON, zero insignificant whitespace, object keys sorted lexicographically by Unicode code point, array order preserved, integer values emitted without `.0`.
   - Hashing rule: full 64-char lowercase hex SHA-256 over `cases` (spec without `roster`), `roster` (`roster` object alone), and full `spec`.
   - Roster separation rule (F9): only live operational bindings (`seating`, `caps`, `spendCapUsd`, `grants`) live in `roster`. Every graph definition, schema, and loop `bound` lives in `cases`, so changing a model/cap preserves `casesHash` while changing a bound (`50 -> 10`) changes `casesHash`.
2. **`telar.scenario/1` and single `telar` binary (F6, F14)**:
   - Published in [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json) (`inlineSpec` references `./telar.spec.v1.schema.json`; no `replay` opt-out switch).
   - One binary (`telar` from `crates/telar-cli`) exposes two subcommands over one `telar_scenario::loader`:
     - `telar check scenario <paths...>` — validates scenario JSON, resolves relative `spec` files via `FilesPower`, admits the `telar.spec/1` spec, checks `$alias` bound-before-use and protocol/state/role/check cross-references, and prints field-by-field diagnostics (`path: message (fix: ...)`). Exit `0` if valid, `1` if invalid.
     - `telar scenario run <paths...> [--plugin <ns>=<cmd>] [--allow-unsupported]` — runs `loader` -> capability preflight -> step execution -> mandatory end-of-run SQLite replay from a fresh `Engine` reading only `trail.sqlite`.
   - Default exit codes for `telar scenario run`:
     - `0`: all scenarios `Passed` (including mandatory replay).
     - `1`: any scenario `Failed`, `ReplayMismatch`, or `Invalid`.
     - `2`: any scenario `Unsupported` (non-zero by default per L14; returns `0` only when `--allow-unsupported` is passed explicitly for cross-milestone conformance sweeps and zero scenarios are `Failed`/`ReplayMismatch`/`Invalid`).
3. **Stdio v1 installation plugin protocol (F5, `telar-proto#5` / `#25`)**:
   - When a scenario contains namespaced inputs (`<ns>.<name>`) or `expect.extensions["<ns>.*"]`, preflight checks whether `--plugin <ns>=<cmd>` was provided. Without a matching plugin, the scenario returns `ScenarioOutcome::Unsupported` (exit `2`).
   - With `--plugin <ns>=<cmd>`, `telar-scenario` launches `<cmd>` via `telar_powers::process::ProcessPower` and exchanges newline-delimited JSON (`v: 1`):
     - Request: `{"v":1,"op":"handle-input","input":{...},"scenarioConfig":<raw JSON or null>}`
     - Response: `{"v":1,"ok":true,"extensions":{"<ns>.<key>":<value>,...}}` (or `{"v":1,"ok":false,"code":"...","message":"..."}`).
   - The runner persists `Fact::ExtensionObserved` into `trail.sqlite` in the same step transaction so end-of-run replay verifies extension state directly from the trail with zero re-execution of the plugin.

## 5. Test Seam and T2's First Scenarios

1. **`t2/check-gated-release`** ([examples/t2-gated-check.scenario.json](examples/t2-gated-check.scenario.json)): rejects wrong-typed `open` (`{ "version": 123 }` -> `INVALID_CASE_DATA`), opens a valid case, ignores mismatched check evidence, advances clock, traverses two check-gated steps into `released` (`Closed`), opens and cancels a second case, persists to SQLite, and passes mandatory replay.
2. **`t2/spec-vectors-parity`**: loads [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) and asserts all four canonical SHA-256 hash vectors (`base`, `roster-only-change` keeping identical `casesHash`, `bounded-loop-max-50`, `bounded-loop-max-10` changing `casesHash`) plus all four `runtimeDataVectors`.
3. **`t2/any-and-static-bound`**: runs a step gated by `any` of two checks and verifies static admission rejects an unbounded cycle (`SpecProblem::UnboundedCycle`) while admitting a bounded cycle (`bound: { max: 2, onLimit: "owner" }`). Runtime bound-limit debt resolution is tested in T5a where seats and debts exist.
4. **`t2/restart-replay-and-impossible-transition`**: runs a scenario against a file-backed `trail.sqlite` opened via `FilesPower::open_sqlite`, drops the `Engine` and spec completely, reopens `trail.sqlite` in a fresh `Engine::replay_from_store` with zero inline spec, and verifies identical recovered state; then injects a well-shaped `StepTaken { from: "verified", to: "released" }` on a case still in `"boarded"` and asserts `ReplayError::ImpossibleTransition`.
5. **`t2/sqlite-append-only-and-a7`**: verifies SQLite rejects `UPDATE`, `DELETE`, AND `INSERT OR REPLACE` on an existing `id` under the store's actual connection settings (preserving original `seq` and `payload`), verifies `spec_artifacts` rejects `UPDATE`/`DELETE` and hash mismatch, and verifies corrupted `StoredEntry` rows fail `StoredEntry::check`.
6. **`t2/files-power-scope`**: verifies `FilesPower::open_sqlite` succeeds inside a granted root (creating DB + WAL sidecars), refuses paths outside the root, refuses pre-planted symlinks at `<db>` or `<db>-wal`, and refuses `ATTACH DATABASE` through `GrantedSqlite`; verifies `FilesPower::read_to_string` refuses scenario/spec reads escaping the granted root.
7. **`t2/loud-unsupported-and-invalid`**: runs a valid `telar.scenario/1` using `answer`, `message`, and `guild.config-check` (without `--plugin`) asserting `ScenarioOutcome::Unsupported` with exit code `2` by default and exit `0` only with `--allow-unsupported`; runs malformed JSON, unknown state, and unbound `$alias` asserting `ScenarioOutcome::Invalid` with field paths and exit code `1`.

## 6. What T2 Removes or Keeps Out

Kept strictly out of T2 (implemented in T5a or later slices):

- No `telar-js` / QuickJS integration (A6).
- No actions execution (`call-action` is parsed so preflight reports `Unsupported`).
- No `message`, `answer`, `debt`, `seat`, `view`, `authorization`, `record-data`, `open-child`, child completion, cascading cancel, or runtime bound-limit execution (parsed for honest `Unsupported` reporting in T2; implemented in [T5a](t5a-engine.md)).
- No hot `adopt` / `MigrationData` execution.
- No `measures` table yet (joins in the observability slice).
- No `async` or `tokio`.

## 7. Resolved Decisions (Formerly Open Questions)

All Round 1 open questions are resolved in the build log (`decisions.tsv`):

1. **Q1 (`telar-store` crate)**: Decided — `telar-store` is a sibling crate beside `telar-std`; `telar-powers` owns file-backed `GrantedSqlite` handles (L13, F7).
2. **Q2 (`UNSUPPORTED` exit code)**: Decided — non-zero exit (`2`) by default; `--allow-unsupported` only for explicit cross-milestone sweeps (L14, F6).
3. **Q3 (`serde_json` in `telar-core`)**: Decided — allowed in `[workspace.metadata.dependencies.telar-core].normal` alongside `sha2` (L15).
4. **Single `telar` CLI**: Decided — `telar-cli` ships one `telar` binary with `telar check scenario` and `telar scenario run` over `telar-scenario`'s single loader (L16, F6).
5. **T4 installation plugin contract (F5)**: Recommended and specified in §4 — stdio v1 NDJSON plugin hook via `telar scenario run --plugin <ns>=<cmd>` mediated by `telar-powers::process`, keeping QuickJS out of Milestone A while running the real TypeScript validator on raw valid and invalid configs.
