# T4a Design: Stdio Extension Hook for Scenario Runner (`telar`)

## 1. Goal and Binding Decisions

Add the generic stdio v1 extension hook to `telar-powers::process`, `telar-scenario`, and `telar-cli` so `telar scenario run` can execute installation-owned namespaced inputs (starting with `telar-guild` T4's `guild.config-check`) using `telar`'s already-decided stdio protocol while keeping `telar-core` pure, QuickJS out of Milestone A, and mandatory restart replay completely plugin-free.

T4a is T4's engine slice (depends on T2, blocks `telar-guild` T4; build log L28, F5). It stays strictly out of T2's acceptance.

Binding decisions implemented:

- **Decided stdio v1 protocol (`telar-proto#5` `op/ext/PROTOCOL.md`, `#25`, build log L28)**: UTF-8 newline-delimited JSON with startup `declare`, ID-correlated `call` and `answer` or `error`, and clean EOF shutdown. Language-neutral (a Node/Effect executable satisfies `#25` without QuickJS).
- **Explicit executable + argv via `ProcessPower` (A3, F5)**: `telar-cli` mints `Grant(PowerKind::Process { allowed_execs })` for explicit `(executable, argv)` tuples — **never** a shell command string (`sh -c`). Note on `#5`'s trust model: a launch grant approves starting the native executable, but does not OS-sandbox native code.
- **Plugin-free deterministic replay (A7, F5, F18)**: Every plugin response is validated and persisted as `Fact::ExtensionObserved` carrying step identity and a digest of the resolved input (including `scenarioConfig`). Restart replay reconstructs observations from the trail alone and never launches any plugin.

## 2. Wire Contract (`telar-proto#5` `op/ext/PROTOCOL.md`)

All frames are UTF-8 NDJSON on `stdin`/`stdout`; `stderr` is diagnostic only.

### 1. Startup `declare` (plugin -> host)

Immediately on launch, the plugin writes one `declare` line and flushes:

```json
{
  "type": "declare",
  "v": 1,
  "name": "guild-config",
  "capabilities": [],
  "opens": [],
  "fills": ["input:guild.config-check"],
  "wraps": []
}
```

`telar.stdio.v1.schema.json` models the full decided v1 protocol (`op/ext/PROTOCOL.md`): `capabilities`, `opens`, `fills`, and `wraps` are optional (omitted lists default to `[]`), `opens` entries may be a point string or `{ "point": "<str>", "mode": "one" | "many" }`, and `call` allows optional `wrap: boolean`.

Host T4a hook-subset domain checks (run after wire schema validation, failing load with `bad_declare` on any violation):

- `type == "declare"`, `v == 1`, non-empty `name`.
- `opens` and `wraps` MUST be empty (omitted or `[]`): T4a's scenario hook supports `fills` only, so non-empty `opens` (string or object entries) or `wraps` are explicitly refused as unsupported hook behavior rather than rejected as malformed wire JSON or silently accepted.
- Every entry in `capabilities` is within the plugin's granted capabilities (for T4's pure validator, `capabilities` MUST be empty; any plugin callback `call` to `cap:*` receives `{"type":"error","id":...,"code":"capability_refused","message":"..."}`, and any plugin callback `call` with `wrap: true` receives `{"type":"error","id":...,"code":"unsupported_wrap","message":"..."}`).
- Every `fills` entry for a scenario input has form `input:<ns>.<name>` where `<ns>` matches the CLI-granted plugin namespace (for example, `guild`).
- A `fills` entry for a computed check has form `check:<ns>.<name>` under the same namespace rule (T7a). It fills the check whose spec `evaluator` is `<ns>.<name>`. The host calls it with `args` set to the check's validated arguments, and the answer `value` must match `$defs/checkAnswerValue` in `telar.stdio.v1.schema.json`: `{ "holds": <bool>, "evidence"?: <non-empty string> }`. A non-boolean `holds`, an empty `evidence`, an extra key or an `error` reply fails the step loudly. The check is recorded as `CheckObserved` with its arguments and evaluator, so replay reads it from the trail and never launches the plugin ([ADR 0028](../adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)). Preflight accepts a plugin evaluator when its namespace has a configured `--plugin`. A plugin that does not declare the point fails the run at the first call.

### 2. Step Invocation `call` (host -> plugin)

For each scenario step whose `input.kind` is `<ns>.<name>` (zero-based `step_index`):

```json
{
  "type": "call",
  "id": "s-1",
  "point": "input:guild.config-check",
  "args": {
    "stepIndex": 0,
    "input": { "kind": "guild.config-check", "rawConfig": {} },
    "scenarioConfig": null
  }
}
```

Calls are serialized one at a time per plugin process.

### 3. Reply `answer` or `error` (plugin -> host)

Success:

```json
{
  "type": "answer",
  "id": "s-1",
  "value": {
    "extensions": {
      "guild.config-errors": [],
      "guild.resolved-repo": {}
    }
  }
}
```

Failure:

```json
{
  "type": "error",
  "id": "s-1",
  "code": "INVALID_INPUT",
  "message": "missing rawConfig"
}
```

### 4. Host Validation Before Recording

Before accepting `answer`:

1. `answer.id` MUST equal the active call's `id` (`s-1`).
2. `answer.value.extensions` MUST be a JSON object.
3. Every key in `extensions` MUST match `^[a-z][a-z0-9-]*\.[a-z][a-z0-9-]*$` AND start with the plugin's granted namespace `<ns>.` (a `guild` plugin can never write `other.*` keys).
4. Any mismatch or premature EOF fails the scenario with `ScenarioOutcome::Failed` (never silently ignored).

## 3. Data Shapes and Trail Persistence

### `telar_core::trail::ExtensionObservation` and `Fact` Addition (A7-Safe)

```rust
pub struct ExtensionObservation {
    step_index: StepIndex,
    point: ExtensionPoint,
    input_digest: InputDigest, // SHA-256 of RFC 8785 canonical JSON of { input, scenarioConfig }
    extensions: ExtensionOutput, // guaranteed namespace == point.namespace()
}

Fact::ExtensionObserved(ExtensionObservation)
```

- `ExtensionObservation::new(step_index, point, input_digest, entries)` derives the expected namespace strictly from `point.namespace()` and constructs `ExtensionOutput` against it internally, making a mismatched `(point, extensions)` pair unrepresentable both live and on replay.
- **Narrow A7-safe commit seam (`Engine::record_extension_observation`)**: `Entry::from_engine` remains strictly `pub(crate)` (no public raw `Entry` constructor). `telar-core::case::Engine` exposes `record_extension_observation(&mut self, observation: ExtensionObservation, provenance_ref: Option<String>) -> Result<Entry, EngineError>`, which opens an atomic `StagedBatch`, assigns deterministic `BatchId`, `FactId`, `TimestampMs`, and pinned `spec_version` (`casesHash`), stages `Fact::ExtensionObserved(observation)` via crate-private `Entry::from_engine` through the shared `WorldReducer` (rejecting duplicate `step_index` observations), and commits via `TrailStore::append_batch`.
- On mandatory restart replay (`Engine::replay_from_store`), `ExtensionObserved` populates the replayed per-step extension map keyed by `step_index` (storing `(point, input_digest, extensions)` and rejecting duplicate `step_index` rows with `ReplayError::DuplicateExtensionObservation`) **without spawning any plugin**.
- `telar-scenario` compares live vs replayed extension maps at end-of-run; any divergence returns `ScenarioOutcome::ReplayMismatch`.

### CLI Surface (`telar-cli`)

Explicit executable + argv without shell interpolation:

```bash
telar scenario run \
  --plugin guild --exec node --arg scripts/guild-config-plugin.ts \
  -- scenarios/config/
```

Multiple `--plugin <ns> --exec <bin> [--arg <a1> --arg <a2> ...]` groups are supported. Running a scenario containing `<ns>.<name>` inputs without a matching `--plugin <ns>` continues to return `ScenarioOutcome::Unsupported` (exit `2`).

## 4. Module Additions

- `telar-core::trail` & `telar-core::case`: `ExtensionPoint`, `ExtensionOutput`, opaque `ExtensionObservation`, `Fact::ExtensionObserved(ExtensionObservation)`, `Fact::case_id() -> Option<&CaseId>`, `StoredEntry::check` nullable `case_id` enforcement, `WorldReducer` duplicate-`step_index` check, and narrow A7-safe `Engine::record_extension_observation`.
- `telar-powers::process`: `ProcessPower::spawn_stdio(&self, exec: &str, args: &[String]) -> Result<GrantedStdioProcess, ProcessError>` validating `(exec, args)` against `Grant(PowerKind::Process { allowed_execs })` and exposing line-oriented `write_line`, `read_line`, and `close_stdin_and_wait` (no shell).
- `telar-scenario::plugin`: schema-driven `#5` `PROTOCOL.md` codec validated once against embedded `telar.stdio.v1.schema.json` (plus explicit T4a hook-subset checks), namespace + call-ID + shape validator, and RFC 8785 `input_digest` computation.
- `telar-cli`: `--plugin <ns> --exec <bin> [--arg <arg>...]` parsing, `ProcessPower` grant minting, and `FilesPower` sorted directory expansion.

## 5. Test Seam (T4a Proofs)

1. **Bad declare refusal**: test plugin emitting a non-`declare` first frame (or wrong `v`, or foreign namespace in `fills`) fails immediately with `bad_declare`.
2. **Capability refusal**: test plugin with `capabilities: []` issuing a `cap:files.read` callback receives `{"type":"error","code":"capability_refused",...}`.
3. **Call-ID & namespace enforcement**: mismatched `answer.id` or foreign extension key (`other.foo` from `guild` plugin) fails the step loudly.
4. **Plugin-free restart replay**: run a scenario using a counter/canary test plugin through `telar scenario run --plugin ...`, assert the plugin is launched exactly once during live execution and **zero** times during mandatory restart replay, and verify tampered `ExtensionObserved` (`input_digest` or `extensions` changed) fails replay.
5. **No-plugin refusal**: running the same scenario without `--plugin` returns `Unsupported` (exit `2`).

## 6. Builder Notes

- **BN2:** Route only points declared in `fills`. Add a right-namespace but unregistered-point test case (e.g., `guild.unregistered-op` when `fills` lists only `input:guild.config-check`) asserting refusal. In the tamper test, retain the original live result as the comparison baseline — store-only replay cannot independently prove that a structurally valid replacement payload matches a plugin call it never repeats.
- **N4 (`config` object rule & `world.extensions`):** Relative `config` paths MUST resolve to a JSON object, matching inline `config` in `telar.scenario.v1.schema.json` (arrays, primitives, and `null` fail `load_scenario` at `config`). `world.extensions` remains explicitly `UNSUPPORTED` in T4a because T4a `call.args` forwards only `{ stepIndex, input, scenarioConfig }`; never silently discard `world.extensions` (add a test proving `world.extensions` returns `Unsupported` even when `--plugin <ns>` is active).
- **N5 (digest syntax vs mismatch, duplicate observations, nullable `case_id`):** `Sha256Hex` proves 64-hex digest syntax on replay, not that the digest matches plugin input; keep trail row-shape errors (`TrailError::MalformedPayload`) distinct from live-vs-replay comparison failures (`ScenarioOutcome::ReplayMismatch`), matching BN2. Reject duplicate `ExtensionObserved` rows for the same `step_index` in `WorldReducer` (`ReplayError::DuplicateExtensionObservation`) rather than letting map insertion hide a row. SQLite's `facts.case_id` column is already nullable in T2 (`case_id TEXT`); update `StoredEntry::check`'s per-fact `case_id` check without scheduling an unnecessary schema migration.
- Exact per-call timeout default (e.g., 10 s) and `stderr` capture formatting on plugin crash are settled inside T4a with a failing timeout/crash test.
- Keep `telar-core` free of any plugin process types; `telar-core` only validates, commits (`Engine::record_extension_observation`), and replays `Fact::ExtensionObserved`.

## 7. Boundaries

Every external input crosses one decode path backed by one source of truth, with a conformance test covering every published shape.

| Boundary | Outside data | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|---|
| **Stdio v1 frames** | NDJSON lines on plugin `stdout` (`declare`, `call` callback, `answer`, `error`) | Published Draft 2020-12 schema `docs/design/telar.stdio.v1.schema.json` covering full `PROTOCOL.md` (omitted optional lists, string/object `opens`, `call.wrap`), plus shared wire fixtures `docs/design/examples/t4a-stdio-frames.json` (both added in PR 1, schema embedded in `telar-scenario` via `OnceLock`) | `parse_strict_json` (rejects duplicate keys and lone surrogates) -> `validate_json_schema_with_patterns` against `telar.stdio.v1.schema.json` -> direct projection of already-validated fields into `StdioFrame` (zero second hand-written envelope shape) -> explicit T4a hook-subset domain check (`DeclaredPlugin` rejecting non-empty `opens`/`wraps` and ungranted `capabilities`; `ActiveCall` rejecting `wrap: true` and mismatched `id`). Outbound `call` and `error` frames serialize from `StdioFrame` and validate against the same schema in tests. | `telar-scenario` bidirectional conformance test running every fixture in `docs/design/examples/t4a-stdio-frames.json` (omitted lists, string and `{ point, mode }` `opens`, `call` with and without `wrap: true`, `cap:*` callback, `answer`, `error`, plus negative wire mutations and T4a hook-subset refusals). |
| **Scenario `config`, namespaced inputs, and `expect.extensions`** | Scenario JSON and relative `config` JSON files | Published `docs/design/telar.scenario.v1.schema.json` (already embedded in `telar-scenario::loader`) | `load_scenario_from_str` validates once against the embedded schema, reads relative `config` paths through `FilesPower::read_to_string` + `parse_strict_json` (rejecting escapes outside the granted root and requiring a JSON object matching inline `config`), preserves `world.extensions` as `UNSUPPORTED` in preflight, decodes `namespacedInput` into `ScenarioInput::Extension { kind, payload }` with full payload retained, and decodes `expect.extensions` into `BTreeMap<NamespacedName, Value>`. The runner never re-parses raw scenario JSON. | Loader conformance test covering inline `config`, in-root object / non-object / out-of-root relative `config`, `world.extensions` still refused as `Unsupported` with `--plugin`, namespaced inputs with arbitrary fields, and valid/invalid `expect.extensions` keys through `load_scenario`. |
| **CLI plugin arguments and launch grant** | `--plugin <ns> --exec <bin> [--arg <v>...]` flags and directory paths passed to `telar` | `PluginSpec` CLI parser in `telar-cli` -> `PowerKind::Process { allowed_execs }` inside unforgeable `Grant` | CLI parses each group into `(Namespace, AllowedCommand)` (rejecting duplicate namespaces, invalid namespace syntax, missing or empty `--exec`), mints one `Grant(PowerKind::Process { allowed_execs })`, and passes `ProcessPower` into the runner. `ProcessPower::spawn_stdio` checks exact `(executable, args)` equality against its `Grant` before spawning. Directory expansion lists sorted `*.scenario.json` files through `FilesPower`. | CLI parse matrix, `telar-powers` `trybuild` compile-fail tests (no spawning or `GrantedStdioProcess` construction without a `Grant`), and live allow/refuse/timeout/crash tests. |
| **Trail persistence & replay (`Fact::ExtensionObserved`)** | Live observations committed by runner and persisted SQLite `facts` rows read during mandatory post-run replay and `telar scenario replay` | `telar_core::trail::ExtensionObservation`, `Fact::ExtensionObserved`, `StoredEntry::check` (Rule A7), and `Engine::record_extension_observation` | Live: runner builds `ExtensionObservation::new(step_index, point, input_digest, entries)` and commits via `Engine::record_extension_observation` (using crate-private `Entry::from_engine`). Replay: `SqliteTrailStore` parses payloads via `parse_strict_json` -> `StoredEntry::check` decodes with `#[serde(deny_unknown_fields)]`, checks `case_id IS NULL`, converts `step_index` through `json_integer_u64`, builds `ExtensionObservation::new` (binding `extensions` keys to `point.namespace()`), and applies through `WorldReducer` (rejecting duplicate `step_index`). | SQLite round-trip test persisting (via `Engine::record_extension_observation`) and replaying `ExtensionObserved` alongside all T2 facts, plus tampered-row tests (non-null `case_id`, unknown field, fractional `step_index`, malformed `point`, foreign extension key namespace, duplicate `step_index`, and live-vs-replay `ReplayMismatch` on altered `input_digest` or `extensions`). |

## 8. Invariants as Types

Core and runner types encode invariants at construction rather than scattering runtime checks:

| Type | Owner | Invariants enforced at construction | Unrepresentable failure class |
|---|---|---|---|
| `Namespace(String)` | `telar-core::protocol` | Matches `^[a-z][a-z0-9-]*$` (`is_identifier`), private inner field | Empty, uppercase, or dotted string accepted as a plugin namespace |
| `NamespacedName` | `telar-core::protocol` | Pairs `(Namespace, Identifier)` matching `^[a-z][a-z0-9-]*\.[a-z][a-z0-9-]*$`; exposes `namespace()` | Ad-hoc `split('.')` drift across `declare`, `answer`, `expect.extensions`, and trail replay |
| `ExtensionPoint` | `telar-core::trail` | Closed enum (`ExtensionPoint::Input(NamespacedName)` serialized as `input:<ns>.<name>`); exposes `namespace()` | Malformed point strings or unprefixed input kinds |
| `ExtensionOutput` | `telar-core::trail` | Wraps `(Namespace, BTreeMap<NamespacedName, Value>)`, constructible only via `ExtensionOutput::new(expected_ns, entries)` verifying every key belongs to `expected_ns` | A `guild` plugin writing `other.foo` in live execution or tampered trail replay |
| `ExtensionObservation` | `telar-core::trail` | Opaque struct with private fields `{ step_index, point, input_digest, extensions }`, constructible only via `ExtensionObservation::new(step_index, point, input_digest, entries)` which derives `expected_ns` strictly from `point.namespace()` | Forming a live or replayed `Fact::ExtensionObserved` whose `extensions` namespace differs from `point.namespace()` |
| `InputDigest(Sha256Hex)` | `telar-scenario::plugin` / `telar-core::trail` | Computed live only via `InputDigest::from_call(input, scenario_config)` over RFC 8785 `canonicalize_json` + `sha256_hex`; decoded on replay via `Sha256Hex::new` (enforces 64-hex syntax on replay; live-vs-replay mismatch is caught by baseline comparison) | Non-canonical digest live or non-64-hex digest row on replay |
| `StepIndex(u64)` | `telar-core::trail` | Decoded strictly through the single shared `json_integer_u64` converter | Fractional floats accepted or integral floats silently dropped |
| `AllowedCommand` | `telar-core::world` | Non-empty trimmed `executable` plus explicit `args: Vec<String>`, carried inside `PowerKind::Process { allowed_execs }` (widening T2's unit `PowerKind::Process` variant) | Empty executable or shell command-string interpolation |
| `GrantedStdioProcess` | `telar-powers::process` | Opaque struct constructible only by `ProcessPower::spawn_stdio` after grant membership check | Spawning outside A3 grants (`trybuild`-enforced) |
| `DeclaredPlugin` & `ActiveCall` | `telar-scenario::plugin` | `DeclaredPlugin` exists only after schema-validated `declare` passes T4a domain checks (`v == 1`, non-empty `name`, empty `opens`/`wraps`, granted `capabilities`, `fills: BTreeSet<ExtensionPoint>` within the granted `Namespace`); `call` checks `fills.contains(&point)` and creates a linear `ActiveCall { id: CallId, point }` consumed only by a reply with matching `id` | Calling a plugin before `declare`, accepting unsupported `opens`/`wraps`, routing an unregistered point (BN2), or accepting a mismatched `answer.id` |
| `Fact::case_id(&self) -> Option<&CaseId>` | `telar-core::trail` | Widened from `&CaseId` once `ExtensionObserved` lands; `StoredEntry::check` enforces `self.case_id.as_deref() == fact.case_id().map(CaseId::as_str)` (requiring `None` for `ExtensionObserved` and `Some(fact_id)` for case-scoped facts) | Storing a bogus case ID on an extension observation or omitting `case_id` on a case fact |

## 9. Size Plan

Estimated total: **~2,700 changed lines** across **4 dependency-ordered PRs**, each at most 1,000 changed lines and independently green on `just check`:

| PR | Scope | Est. changed lines | Independent proof (`just check`) |
|---|---|---:|---|
| **1** | `docs/design/telar.stdio.v1.schema.json` + `docs/design/examples/t4a-stdio-frames.json`; `telar-core` `Namespace`, `NamespacedName`, `ExtensionPoint`, `ExtensionOutput`, `ExtensionObservation`, `AllowedCommand`, widened `PowerKind::Process { allowed_execs }`, `Fact::case_id() -> Option<&CaseId>`, `Fact::ExtensionObserved(ExtensionObservation)`, `StoredEntry::check` nullable `case_id` enforcement, `WorldReducer` duplicate-`step_index` check, `Engine::record_extension_observation`, `ReplayedWorld::extension_observations`; `telar-store` round-trip tests (reusing T2's already-nullable `facts.case_id` column) | ~750 | Unit, `trybuild` A7, `Engine::record_extension_observation`, and SQLite round-trip + duplicate/tamper tests green |
| **2** | `telar-powers::process` `ProcessPower::spawn_stdio` -> `GrantedStdioProcess` with explicit argv allowlist, line I/O, per-call timeout, and `stderr` capture on failure | ~550 | `trybuild` A3 compile-fail tests + allow/refuse/timeout/crash process tests green |
| **3** | `telar-scenario::loader` (object-only relative `config` loading via `FilesPower`, retained `ScenarioInput::Extension` payload, `StepExpect.extensions`, explicit `world.extensions` unsupported preservation); `telar-scenario::plugin` (`DeclaredPlugin`, `ActiveCall`, single schema-validated frame projection + T4a hook-subset checks, `cap:*`/`wrap: true` refusal, RFC 8785 `InputDigest`); runner live execution via `Engine::record_extension_observation` + plugin-free replay comparison | ~850 | Bidirectional `t4a-stdio-frames.json` conformance matrix, BN2 unregistered-point refusal, `world.extensions` refusal, canary plugin-free replay, and tamper/`ReplayMismatch` tests green |
| **4** | `telar-cli` `--plugin <ns> --exec <bin> [--arg ...]` parsing, `ProcessPower` grant minting, `FilesPower` sorted directory expansion for scenario directories, and end-to-end CLI tests | ~550 | CLI flag validation, canary `--plugin` run, standalone `telar scenario replay`, and missing-plugin exit `2` tests green |

## 10. Decided Cross-Slice Contracts

- **OQ3 (Decided):** `telar --version` lands as a small prerequisite PR right after T2 merges, before the `telar-guild` T3 builder starts, giving `telar-pin.json` one stable version check. Directory arguments (via `FilesPower` sorted `*.scenario.json` expansion) land in T4a PR 4; until then, T3's `scripts/run-scenarios.ts` passes explicit sorted scenario file paths.
