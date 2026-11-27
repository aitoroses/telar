# T2 Design: Minimal Engine Running `telar.scenario/1`

## 1. Goal and Binding Decisions

Build the smallest `telar` engine in Rust that admits `telar.spec/1` (profile `m1`), persists an append-only SQLite trail with its referenced spec artifacts, runs cases with check-gated steps, replays any persisted trail independently after restart verifying both pinned versions and recorded transition evidence, and ships one `telar` CLI binary (`telar check scenario`, `telar scenario run`) backed by one shared loader.

Binding decisions implemented:

- **Core vocabulary only (A1)**: `telar-proto#3`, `GLOSSARY.md` Core, `docs/structure.md#a1`. `telar-core` contains no installation words and never hardcodes `telar-std` schema names.
- **Spec as data (`telar.spec/1`, profile `m1`)**: `telar-proto#6`, `telar-proto#18`, [telar.spec.v1.schema.json](telar.spec.v1.schema.json). Exact RFC 8785 (JCS) canonical JSON bytes and 64-hex SHA-256 hashes (`cases`, `roster`, `spec`); runtime-retained `TypeSchema` descriptors; decided future fields (`actionDecl.class/revert/release`, `protocol.roleViews`) admitted cleanly and reported `UNSUPPORTED` by T2 preflight.
- **Pure, synchronous core (A2)**: `telar-proto#25`, `telar-proto#27`, `docs/structure.md#a2`. Zero OS I/O, clocks, threads, or async runtime in `telar-core`.
- **Four powers isolated behind grants (A3)**: `telar-proto#5`, `telar-proto#27`, `docs/structure.md#a3`. OS file reads, file-backed SQLite opens (including WAL/SHM/journal sidecars and `ATTACH` prevention), and wall clocks live exclusively in `telar-powers`.
- **One-way crate DAG and single module surface (A4, A5, A6)**: `telar-core` has five modules (`case`, `protocol`, `seat`, `trail`, `world`), each with private `mod lib;` and `pub use` in `<module>/mod.rs`; `telar-store` is a sibling crate beside `telar-std` (build log L13); QuickJS stays out of Milestone A (`telar-js` empty).
- **Checked trail boundary and evidence-checked replay (A7, F4, F18)**: Live trail types never derive `Deserialize`; `StoredEntry::check` validates every row; replay checks every case fact against its pinned `casesHash` and processes facts sequentially through the same visit-scoped evidence reducer as live execution without re-running external checks.
- **One `telar` binary and loud failure (L14, L16)**: `telar check scenario` and `telar scenario run` share one loader; `UNSUPPORTED` exits non-zero (`2`) by default; mandatory end-of-run replay for every passing scenario.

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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BatchId(String);

/// Full 64-character lowercase hexadecimal SHA-256 of RFC 8785 canonical JSON.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CasesHash(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RosterHash(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpecHash(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimestampMs(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(u64);
```

### Runtime-Retained `telar.spec/1` Shapes (`telar_core::protocol`)

`StoredInstallationSpec::admit(self) -> Result<InstallationSpec, Vec<SpecProblem>>` validates [telar.spec.v1.schema.json](telar.spec.v1.schema.json) (admission profile `m1`):

1. Validates `format == "telar.spec/1"`, optional `profile == "m1"`, and all identifier rules.
2. Validates `schemas`: every `ref` targets a declared schema with zero cyclic `ref` chains; rejects unknown fields (no `pattern` constraint in profile `m1`, avoiding JS-vs-Rust regex dialect splits — see §4).
3. Validates `classes`, `roles`, `checks`, `actions` (including optional `class`, `revert`, `release` references), `messages` (logic-less `{{field}}` placeholders checked against payload struct fields), and `protocols`:
   - `governedBy` exists in `classes`; every class role exists in `roles`; every `requires` check exists in `checks`.
   - Every check `input`, action `input`/`output`, message `payload`, and protocol `data` exists in `schemas`.
   - Every key in `protocol.roleViews` exists in `roles`; effective view policy on a protocol is `protocol.roleViews[role]` falling back to `spec.roles[role]` (F20).
   - Every `start` and `final` state exists in `states`; no outgoing edge leaves a `final` state; every non-final state is reachable from `start` and can reach a `final` state; every directed cycle passes through at least one step with a `bound` whose `onLimit` role exists in `roles`; every `children` protocol exists in `protocols`; step names are unique per protocol.
4. Canonicalizes `cases` (all top-level keys except `roster`), `roster`, and full `spec` per RFC 8785 (JCS) and computes 64-hex SHA-256 `CasesHash`, `RosterHash`, and `SpecHash`.
5. Retains all runtime descriptors (`schemas`, `ProtocolSpec.data_schema`, `CheckDecl.input_schema`, `roles`, `roleViews`, `classes`, `actions`, `messages`, `steps`, canonical `cases_json`).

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
    String { brand: Option<String>, non_empty: bool },
    Number { brand: Option<String>, integer: bool, min: Option<f64>, max: Option<f64> },
    Boolean { brand: Option<String> },
    Literal(LiteralValue),
    Enum { values: Vec<String> },
    Array { item: Box<TypeSchema>, non_empty: bool },
    Struct { fields: BTreeMap<String, FieldSchema>, validator: Option<String> },
    Union { tag: String, variants: BTreeMap<String, TypeSchema> },
    Ref(SchemaName),
}

pub trait ValueValidator {
    fn validate(&self, value: &serde_json::Value) -> Result<(), String>;
}
```

Runtime validation runs on every `open` (`data` against `protocol.data_schema`, rejecting unknown fields) and every `world-event(check)` (`args` against `check.input_schema`). Opening `release` with `{ "version": 123 }` returns `EngineError::InvalidCaseData { field: "version", ... }` (`code: "INVALID_CASE_DATA"`) and writes zero facts. Any struct carrying a `validator` ID calls the injected `ValidatorRegistry` (empty in T2; preflight reports `UNSUPPORTED` if a spec uses an unregistered validator ID).

### Case State Machine (`telar_core::case`)

`CasePhase` separates entering a final state from closure (`telar-proto#20`, `#25`):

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

### Trail Shapes with A7 Boundary, Spec Artifacts, and Atomic Batches (`telar_core::trail`)

Only `StoredEntry` and `StoredSpecArtifact` derive `Deserialize` (`rules/a7.yml`). Every `Entry` carries its `batch_id` identifying the single atomic engine input that produced it:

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
    pub batch_id: String,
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
}

pub trait TrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError>;

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError>;
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError>;
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}
```

### Independent Evidence-Checked Restart Replay (`Engine::replay_from_store`, F4, F18)

`Engine::replay_from_store(store: &dyn TrailStore) -> Result<ReplayedWorld, ReplayError>` reads ONLY from `store` (zero inline spec argument, zero external check/plugin re-execution):

1. Reads every `StoredSpecArtifact`, verifies `sha256(canonical_json) == cases_hash` (`ReplayError::ArtifactHashMismatch` on tampering), and admits each `cases` artifact.
2. Reads all `StoredEntry` rows in `seq ASC` order, converts each via `StoredEntry::check` (A7), and groups contiguous rows by `batch_id` (failing with `ReplayError::SplitBatch` if a `batch_id` reappears later).
3. Applies each atomic batch against the replayed world:
   - **`CaseOpened`**: `case_id` must be unused; `entry.spec_version` must exist in admitted `spec_artifacts`; `protocol` must exist; `data` must validate against `protocol.data_schema`. Pins `case.spec_version = entry.spec_version`.
   - **Pinned-version invariant (F4)**: Every subsequent fact referencing `case_id` MUST satisfy `entry.spec_version == case.spec_version`; any mismatch fails immediately with `ReplayError::PinnedVersionMismatch` (no silent version switch without an explicit migration fact, which is out of scope in Milestone A).
   - **`CheckObserved`**: `case_id` must be `Open`; `args` must validate against `check.input_schema`; records `(check, args, ok)` as the latest observation for `(check, args)` on `case`'s current `visit` through the shared evidence reducer.
   - **`StepTaken` evidence check (F18)**: Facts within each batch are processed sequentially through the same visit-scoped evidence reducer as live execution. `case` must be `Open`, `case.state == from`, `visit == case.visit + 1`, `(step, from, to)` must exist in `pinned_spec.protocols[case.protocol]`, AND **every need in `step.needs` must be justified by the latest matching observation on the current `visit`** (for `NeedSpec::Check`, the latest `CheckObserved { check, args: resolved_args, ok }` for this case on the current `visit` must have `ok == true` — never reusing an observation from a previous visit even within the same batch; for `NeedSpec::Any`, at least one branch justified). Missing or retracted evidence fails with `ReplayError::UnjustifiedTransition`. Advancing clears per-visit observations and increments `visit`.
   - **`CaseClosed`**: `case` must be in `fact.state` and `fact.state ∈ protocol.final_states`.
   - **`CaseCancelled`**: `case` must not already be terminal.

### World Ports and Scenario Outcome

```rust
pub trait Clock {
    fn now_utc_ms(&self) -> TimestampMs;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualClock {
    now: TimestampMs,
}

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
│       ├── protocol/         # mod.rs + lib/: branded IDs, m1 admission, RFC 8785 canonicalizer + SHA-256, TypeSchema validator + ValueValidator trait
│       ├── trail/            # mod.rs + lib/: StoredEntry/StoredSpecArtifact -> Entry (A7), BatchId, Fact, TrailStore port
│       ├── world/            # mod.rs + lib/: PowerKind, Grant, GrantIssuer, Clock trait, ManualClock
│       ├── seat/             # mod.rs + lib/: SeatId, ViewPolicy types (execution in T5a)
│       └── case/             # mod.rs + lib/: CaseMachine, CasePhase, Engine, batch/evidence ReplayVerifier
├── telar-powers/             # Sole crate touching OS files, SQLite files, and wall clock (A3)
│   └── src/
│       ├── clock/            # ClockPower implementing telar_core::world::Clock
│       ├── files/            # FilesPower: read_to_string + open_sqlite -> GrantedSqlite (sidecar + symlink + ATTACH guarded)
│       ├── process/          # skeleton in T2 (implemented in T4 engine slice)
│       └── network/          # skeleton (unchanged in T2)
├── telar-store/              # Sibling crate beside telar-std (L13)
│   └── src/
│       ├── lib.rs            # pub mod sqlite;
│       └── sqlite/           # mod.rs + lib/: SqliteTrailStore (open_in_memory & open_granted(GrantedSqlite))
├── telar-std/                # Pure Rust standard shapes (populated in T5a; no C SQLite)
├── telar-scenario/           # Library ONLY: single loader, validator, preflight, runner, mandatory replay verifier
│   └── src/
│       ├── lib.rs            # pub mod loader; pub mod matcher; pub mod runner;
│       ├── loader/           # mod.rs + lib/: single scenario + spec loader & field-by-field validator
│       ├── matcher/          # mod.rs + lib/: $alias substitution, exact & subset matchers
│       └── runner/           # mod.rs + lib/: capability preflight, check-gated executor, mandatory restart replay verifier
├── telar-cli/                # Single `telar` binary (L16)
│   └── src/
│       └── main.rs           # `telar check scenario <paths...>` and `telar scenario run <paths...> [--allow-unsupported]`
└── telar-js/                 # Unchanged empty crate in Milestone A (A6)
```

### Dependency Direction (A4)

```text
telar-core (deps: serde, serde_json, serde_json_canonicalizer, sha2, thiserror)
  ├── telar-powers (deps: telar-core, rusqlite [bundled], thiserror)
  ├── telar-std    (deps: telar-core, serde, thiserror)
  ├── telar-store  (deps: telar-core, telar-powers, rusqlite [bundled], serde_json, sha2, thiserror)
  └── telar-js     (deps: telar-core)

telar-scenario (deps: telar-core, telar-powers, telar-store, serde, serde_json, thiserror)
telar-cli      (deps: telar-core, telar-powers, telar-store, telar-scenario)
```

### A3 File, SQLite Sidecar, and Clock Boundary (F7)

- **Scenario/spec reads**: `telar-cli` mints `Grant(PowerKind::Files { root })` and passes `&FilesPower` to `telar_scenario::loader`. All reads go through `FilesPower::read_to_string`; no other crate imports `std::fs`.
- **File-backed SQLite**: `FilesPower::open_sqlite(&self, relative_path) -> Result<GrantedSqlite, FilesError>` rejects absolute paths, `..`, and symlinks on target and sidecars (`-wal`, `-shm`, `-journal`), creates missing parent directories inside `root`, opens with `SQLITE_OPEN_NOFOLLOW`, disables `ATTACH`/`DETACH` via dbconfig + authorizer, sets `WAL` / `FULL` / `foreign_keys = ON` / `recursive_triggers = ON`, and returns `GrantedSqlite` (narrow DB ops only, never a raw `PathBuf`).
- **In-memory SQLite**: `SqliteTrailStore::open_in_memory()` requires no file grant and sets `foreign_keys = ON` and `recursive_triggers = ON`.

### SQLite Schema (`trail.sqlite`) — Hardened Append-Only + Durable Spec Artifacts + Batches (F4, F13, F18)

```sql
PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON;

CREATE TABLE IF NOT EXISTS spec_artifacts (
  cases_hash     TEXT    PRIMARY KEY NOT NULL,
  canonical_json TEXT    NOT NULL,
  stored_at_ms   INTEGER NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_update BEFORE UPDATE ON spec_artifacts
BEGIN SELECT RAISE(ABORT, 'spec_artifacts is append-only'); END;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_delete BEFORE DELETE ON spec_artifacts
BEGIN SELECT RAISE(ABORT, 'spec_artifacts is append-only'); END;

CREATE TABLE IF NOT EXISTS facts (
  seq          INTEGER PRIMARY KEY AUTOINCREMENT,
  batch_id     TEXT    NOT NULL,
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

CREATE INDEX IF NOT EXISTS idx_facts_case_seq  ON facts(case_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_batch_seq ON facts(batch_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_kind_seq  ON facts(kind, seq);

CREATE TRIGGER IF NOT EXISTS facts_no_update BEFORE UPDATE ON facts
BEGIN SELECT RAISE(ABORT, 'trail is append-only'); END;

CREATE TRIGGER IF NOT EXISTS facts_no_delete BEFORE DELETE ON facts
BEGIN SELECT RAISE(ABORT, 'trail is append-only'); END;
```

## 4. Contracts Between `telar` and `telar-guild`

1. **Exact canonical bytes and hashing (`telar.spec/1` profile `m1`, F3, F9, F20)**:
   - **Canonicalization**: **RFC 8785 (JCS)** exact byte rules:
     - UTF-8, no BOM, zero insignificant whitespace.
     - Object keys sorted by **UTF-16 code units** (RFC 8785 §3.2.3).
     - Strings escape ONLY `\"`, `\\`, `\b`, `\f`, `\n`, `\r`, `\t`, and `U+0000..=U+001F` as lowercase `\u00xx`. Non-ASCII Unicode scalar values emit as raw UTF-8 (never `\uXXXX`). Lone surrogates are rejected.
     - Numbers are finite IEEE-754 `f64` (`NaN`/`Infinity` rejected, `-0` -> `0`) serialized with ECMAScript `Number::toString` (RFC 8785 §3.2.2.3 — identical to Node's `JSON.stringify` and Rust's `serde_json_canonicalizer`, so `1e-7` is `"1e-7"`, `1e21` is `"1e+21"`, `42.0` is `"42"`).
   - **No regex `pattern` constraint in profile `m1`**: `TypeSchema::String` supports `brand` and `nonEmpty` only; `pattern` is rejected at admission so no JS-vs-Rust regex mismatch can exist.
   - **Profile growth (F20)**: `telar.spec/1` declares admission profile `m1` (default when `profile` omitted). Decided fields for later milestones (`actionDecl.class/revert/release`, `protocol.roleViews`, `call-action`, `answer`, `message`, `authorization`, `children`, `bound-reached`) are admitted cleanly in `m1` and reported `UNSUPPORTED` by T2 preflight rather than `INVALID`. Future milestones introduce new fields or variants additively under a bumped profile (`m2`, ...) so older artifacts remain valid forever.
   - **Shared vectors**: [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) pins exact canonical bytes and 64-hex SHA-256 hashes for `base`, `roster-only-change`, `bounded-loop-max-50`, `bounded-loop-max-10`, `non-ascii-and-escapes`, `numeric-jcs-edges`, plus admitted-as-unsupported (`action-with-revert-and-role-views`), valid/invalid runtime open data, and rejected `pattern` admission. Both Rust and TypeScript tests assert against this exact file.
2. **Single `telar` CLI binary (L14, L16, F6, F14)**:
   - `telar check scenario <paths...>` — single wire & cross-reference validator (`0` valid, `1` invalid with field-path diagnostics). Validates `telar.scenario/1` shape only; installation-specific story inventories live in the installation.
   - `telar scenario run <paths...> [--allow-unsupported]` — runs `loader` -> capability preflight -> check-gated execution -> mandatory fresh-engine replay from `trail.sqlite`. Exit `0` on `Passed`, `1` on `Failed`/`ReplayMismatch`/`Invalid`, `2` on `Unsupported` (`0` on `Unsupported` only with `--allow-unsupported`).

## 5. Test Seam and T2's First Scenarios

1. **`t2/check-gated-release`** ([examples/t2-gated-check.scenario.json](examples/t2-gated-check.scenario.json)): rejects `{ "version": 123 }` (`INVALID_CASE_DATA`), opens valid case, ignores mismatched evidence, advances clock, completes two check-gated steps to `released` (`Closed`), opens and cancels a second case, passes mandatory replay.
2. **`t2/spec-vectors-parity` (F3, F9, F20, BN3)**: loads [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) and verifies all 7 canonical JCS + SHA-256 hash vectors (six core vectors including non-ASCII UTF-8, control escapes, `1e-7` / `1e+21` / `-0` -> `0`, roster-only change preserving `casesHash`, bound `50 -> 10` changing `casesHash`, plus the future-field `action-with-revert-and-role-views` vector), all JCS byte vectors, UTF-16 vs Unicode code-point key ordering, raw-admission rejection of duplicate object keys and lone surrogates, all runtime data vectors, rejection of unsupported `pattern` field, and clean admission + `UNSUPPORTED` preflight for `action-with-revert-and-role-views`.
3. **`t2/any-and-static-bound` (BN2)**: runs an `any` check step; verifies static admission rejects an unbounded cycle (`SpecProblem::UnboundedCycle`) while admitting a bounded cycle, and verifies `telar check scenario` admits a bounded-cycle spec while `telar scenario run` exits non-zero with `UNSUPPORTED` rather than running the cycle without limit handling.
4. **`t2/two-artifact-restart-replay` (F4, BN1)**: persists two distinct `spec_artifacts` (A and B) into one file-backed `trail.sqlite`, runs case `$r1` on A and `$r2` on B, drops the `Engine` and inline specs, reopens via `Engine::replay_from_store` -> recovers both cases cleanly; then tampers a copy by appending a well-shaped `StepTaken` on `$r1` tagged with B's hash (edge existing only in B) -> asserts `ReplayError::PinnedVersionMismatch`.
5. **`t2/replay-rejects-unjustified-step` (F18)**: verifies shared visit-scoped evidence reduction in live execution and replay: (a) appending `StepTaken { from: "boarded", to: "verified", visit: 1 }` with zero preceding `CheckObserved { ok: true }` fails with `ReplayError::UnjustifiedTransition`; (b) a three-fact batch (`CheckObserved(ci, true)`, `StepTaken(queued -> verified)`, `StepTaken(verified -> released)` gated on the same check) fails with `ReplayError::UnjustifiedTransition` because the first step cleared observations; (c) a positive batch recording a fresh `CheckObserved(ci, true)` after the first step passes; (d) `CI true -> CI false -> health true` on a two-check gate does not move until `CI true` is observed again; (e) `StepTaken` from an unreached state fails with `ReplayError::ImpossibleTransition`.
6. **`t2/sqlite-append-only-and-a7` (F13)**: verifies SQLite rejects `UPDATE`, `DELETE`, and `INSERT OR REPLACE` on an existing `id` (preserving original `seq` and `payload`), rejects `spec_artifacts` mutations and hash mismatch, and rejects corrupted `StoredEntry` rows at `StoredEntry::check`.
7. **`t2/files-power-scope` (F7)**: verifies `FilesPower::open_sqlite` creates DB + WAL inside root, refuses paths outside root, refuses pre-planted `<db>` / `<db>-wal` symlinks, and refuses `ATTACH DATABASE`; verifies `FilesPower::read_to_string` refuses escapes.
8. **`t2/loud-unsupported-and-invalid` (F6)**: runs valid scenarios containing `answer`, `message`, `call-action`, or `guild.config-check` asserting `ScenarioOutcome::Unsupported` with exit `2` by default (exit `0` only with `--allow-unsupported`); runs malformed JSON, unknown state, and unbound `$alias` asserting `ScenarioOutcome::Invalid` with exit `1`.

## 6. What T2 Keeps Out

- No `telar-js` / QuickJS integration (A6).
- No stdio v1 plugin hook or `ProcessPower` subprocess execution (belongs to T4's engine slice, build log L28, F5).
- No `message`, `answer`, `debt`, `seat`, `view`, `authorization`, `record-data`, `open-child`, `children`, cascading cancel, or runtime bound-limit execution (implemented in [T5a](t5a-engine.md)).
- No `call-action` execution, live `adopt` / migration, `measures` table, or `async`/`tokio`.

## 7. Builder Notes

Details the T2 builder settles inside the ticket with failing tests first:

- Exact `FactId` and `BatchId` deterministic format (e.g., `"f-000001"` / `"b-000001"`, deterministic across replay).
- Exact CLI flag parsing (minimal hand-written parser or workspace-approved crate) and human-readable stderr layout for `ValidationIssue` / `UnsupportedFeature` / `ReplayDiff`.
- Whether `serde_json_canonicalizer` is added to `[workspace.dependencies]` or JCS serialization is implemented in a small private helper in `telar-core::protocol::lib` (either way, it MUST pass every byte vector in `examples/t2-spec-vectors.json`).
- Exact SQLite error mapping into `StoreError` variants.
