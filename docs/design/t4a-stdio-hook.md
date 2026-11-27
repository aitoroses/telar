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

Host checks (failing load with `bad_declare` on any violation):

- `type == "declare"`, `v == 1`, non-empty `name`.
- Every entry in `capabilities` is within the plugin's granted capabilities (for T4's pure validator, `capabilities` MUST be `[]`; any plugin callback `call` to `cap:*` receives `{"type":"error","id":...,"code":"capability_refused","message":"..."}`).
- Every `fills` entry for a scenario input has form `input:<ns>.<name>` where `<ns>` matches the CLI-granted plugin namespace (for example, `guild`).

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

### `telar_core::trail::Fact` Addition

```rust
Fact::ExtensionObserved {
    step_index: StepIndex,
    point: ExtensionPoint,
    input_digest: InputDigest, // SHA-256 of RFC 8785 canonical JSON of { input, scenarioConfig }
    extensions: ExtensionOutput,
}
```

- Persisted in the step's atomic `batch_id` (`spec_version` set to the active installation's `casesHash`).
- On mandatory restart replay (`Engine::replay_from_store`), `ExtensionObserved` populates the replayed per-step extension map keyed by `(step_index, point, input_digest)` **without spawning any plugin**.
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

- `telar-powers::process`: `ProcessPower::spawn_stdio(&self, exec: &str, args: &[String]) -> Result<GrantedStdioProcess, ProcessError>` validating `(exec, args)` against `Grant(PowerKind::Process)` and exposing line-oriented `write_line`, `read_line`, and `close_stdin_and_wait` (no shell).
- `telar-scenario::plugin`: `#5` `PROTOCOL.md` codec (`declare`, `call`, `answer`, `error`), namespace + call-ID + shape validator, and RFC 8785 `input_digest` computation.
- `telar-cli`: `--plugin <ns> --exec <bin> [--arg <arg>...]` parsing and `ProcessPower` grant minting.

## 5. Test Seam (T4a Proofs)

1. **Bad declare refusal**: test plugin emitting a non-`declare` first frame (or wrong `v`, or foreign namespace in `fills`) fails immediately with `bad_declare`.
2. **Capability refusal**: test plugin with `capabilities: []` issuing a `cap:files.read` callback receives `{"type":"error","code":"capability_refused",...}`.
3. **Call-ID & namespace enforcement**: mismatched `answer.id` or foreign extension key (`other.foo` from `guild` plugin) fails the step loudly.
4. **Plugin-free restart replay**: run a scenario using a counter/canary test plugin through `telar scenario run --plugin ...`, assert the plugin is launched exactly once during live execution and **zero** times during mandatory restart replay, and verify tampered `ExtensionObserved` (`input_digest` or `extensions` changed) fails replay.
5. **No-plugin refusal**: running the same scenario without `--plugin` returns `Unsupported` (exit `2`).

## 6. Builder Notes

- **BN2:** Route only points declared in `fills`. Add a right-namespace but unregistered-point test case (e.g., `guild.unregistered-op` when `fills` lists only `input:guild.config-check`) asserting refusal. In the tamper test, retain the original live result as the comparison baseline — store-only replay cannot independently prove that a structurally valid replacement payload matches a plugin call it never repeats.
- Exact per-call timeout default (e.g., 10 s) and `stderr` capture formatting on plugin crash are settled inside T4a with a failing timeout/crash test.
- Keep `telar-core` free of any plugin process types; `telar-core` only validates and replays `Fact::ExtensionObserved`.

## 7. Boundaries

Every external input crosses one decode path backed by one source of truth, with a conformance test covering every published shape.

| Boundary | Outside data | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|---|
| **Stdio v1 frames** | NDJSON lines on plugin `stdout` (`declare`, `call` callback, `answer`, `error`) | Published Draft 2020-12 schema `docs/design/telar.stdio.v1.schema.json` (added in PR 1, embedded in `telar-scenario` via `OnceLock`) | `parse_strict_json` (rejects duplicate keys and lone surrogates) -> `validate_json_schema_with_patterns` -> `#[serde(deny_unknown_fields)]` decode into `StdioInboundFrame` -> typed domain check (`DeclaredPlugin`, `ActiveCall` reply). Outbound `call` and `capability_refused` frames serialize from typed structs and validate against the same schema in tests. | `telar-scenario` table test routing every inbound and outbound frame variant (optional `capabilities`/`opens`/`fills`/`wraps` omitted and populated, `cap:*` callback, `answer`, `error`) plus negative mutations (unknown field, duplicate key, wrong `v`, non-object `extensions`, foreign namespace key, wrong `id`) through `decode_inbound_frame`. |
| **Scenario `config`, namespaced inputs, and `expect.extensions`** | Scenario JSON and relative `config` JSON files | Published `docs/design/telar.scenario.v1.schema.json` (already embedded in `telar-scenario::loader`) | `load_scenario_from_str` validates once against the embedded schema, reads relative `config` paths through `FilesPower::read_to_string` + `parse_strict_json` (rejecting escapes outside the granted root), decodes `namespacedInput` into `ScenarioInput::Extension { kind, payload }` with full payload retained, and decodes `expect.extensions` into `BTreeMap<NamespacedName, Value>`. The runner never re-parses raw scenario JSON. | Loader conformance test covering inline `config`, in-root and out-of-root relative `config`, namespaced inputs with arbitrary fields, and valid/invalid `expect.extensions` keys through `load_scenario`. |
| **CLI plugin arguments and launch grant** | `--plugin <ns> --exec <bin> [--arg <v>...]` flags and directory paths passed to `telar` | `PluginSpec` CLI parser in `telar-cli` -> `PowerKind::Process { allowed_execs }` inside unforgeable `Grant` | CLI parses each group into `(Namespace, AllowedCommand)` (rejecting duplicate namespaces, invalid namespace syntax, missing or empty `--exec`), mints one `Grant(PowerKind::Process { allowed_execs })`, and passes `ProcessPower` into the runner. `ProcessPower::spawn_stdio` checks exact `(executable, args)` equality against its `Grant` before spawning. Directory expansion lists sorted `*.scenario.json` files through `FilesPower`. | CLI parse matrix, `telar-powers` `trybuild` compile-fail tests (no spawning or `GrantedStdioProcess` construction without a `Grant`), and live allow/refuse/timeout/crash tests. |
| **Trail replay (`Fact::ExtensionObserved`)** | Persisted SQLite `facts` rows read during mandatory post-run replay and `telar scenario replay` | `telar_core::trail::Fact::ExtensionObserved` and `StoredEntry::check` (Rule A7) | `SqliteTrailStore` parses payloads via `parse_strict_json` -> `StoredEntry::check` decodes with `#[serde(deny_unknown_fields)]`, checks `case_id IS NULL`, converts `step_index` through the shared `json_integer_u64` converter, constructs `ExtensionPoint`, `Sha256Hex`, and `ExtensionOutput` (proving every key matches `point.namespace()`), and emits `Entry` via crate-private `Entry::from_engine`. | SQLite round-trip test persisting and replaying `ExtensionObserved` alongside all T2 facts, plus tampered-row tests (non-null `case_id`, unknown field, fractional `step_index`, malformed `point`, foreign extension key namespace, altered `input_digest` or `extensions`). |

## 8. Invariants as Types

Core and runner types encode invariants at construction rather than scattering runtime checks:

| Type | Owner | Invariants enforced at construction | Unrepresentable failure class |
|---|---|---|---|
| `Namespace(String)` | `telar-core::protocol` | Matches `^[a-z][a-z0-9-]*$` (`is_identifier`), private inner field | Empty, uppercase, or dotted string accepted as a plugin namespace |
| `NamespacedName` | `telar-core::protocol` | Pairs `(Namespace, Identifier)` matching `^[a-z][a-z0-9-]*\.[a-z][a-z0-9-]*$`; exposes `namespace()` | Ad-hoc `split('.')` drift across `declare`, `answer`, `expect.extensions`, and trail replay |
| `ExtensionPoint` | `telar-core::trail` | Closed enum (`ExtensionPoint::Input(NamespacedName)` serialized as `input:<ns>.<name>`); exposes `namespace()` | Malformed point strings or unprefixed input kinds |
| `ExtensionOutput` | `telar-core::trail` | Wraps `BTreeMap<NamespacedName, Value>`, constructible only via `ExtensionOutput::new(expected_ns, entries)` verifying every key belongs to `expected_ns` | A `guild` plugin writing `other.foo` in live execution or tampered trail replay |
| `InputDigest(Sha256Hex)` | `telar-scenario::plugin` / `telar-core::trail` | Computed live only via `InputDigest::from_call(input, scenario_config)` over RFC 8785 `canonicalize_json` + `sha256_hex`; decoded on replay via `Sha256Hex::new` | Non-canonical digest or non-64-hex string |
| `StepIndex(u64)` | `telar-core::trail` | Decoded strictly through the single shared `json_integer_u64` converter | Fractional floats accepted or integral floats silently dropped |
| `AllowedCommand` | `telar-core::world` | Non-empty trimmed `executable` plus explicit `args: Vec<String>`, carried inside `PowerKind::Process { allowed_execs }` (widening T2's unit `PowerKind::Process` variant) | Empty executable or shell command-string interpolation |
| `GrantedStdioProcess` | `telar-powers::process` | Opaque struct constructible only by `ProcessPower::spawn_stdio` after grant membership check | Spawning outside A3 grants (`trybuild`-enforced) |
| `DeclaredPlugin` & `ActiveCall` | `telar-scenario::plugin` | `DeclaredPlugin` exists only after a valid `declare` (`v == 1`, non-empty `name`, granted `capabilities`, `fills: BTreeSet<ExtensionPoint>` within the granted `Namespace`); `call` checks `fills.contains(&point)` and creates a linear `ActiveCall { id: CallId, point }` consumed only by a reply with matching `id` | Calling a plugin before `declare`, routing an unregistered point (BN2), or accepting a mismatched `answer.id` |
| `Fact::case_id(&self) -> Option<&CaseId>` | `telar-core::trail` | Widened from `&CaseId` once `ExtensionObserved` lands; `StoredEntry::check` requires `case_id.is_none()` for `ExtensionObserved` and `case_id == Some(fact_id)` for case-scoped facts | Storing a bogus case ID on an extension observation or omitting `case_id` on a case fact |

## 9. Size Plan

Estimated total: **~2,600 changed lines** across **4 dependency-ordered PRs**, each at most 1,000 changed lines and independently green on `just check`:

| PR | Scope | Est. changed lines | Independent proof (`just check`) |
|---|---|---:|---|
| **1** | `docs/design/telar.stdio.v1.schema.json`; `telar-core` `Namespace`, `NamespacedName`, `ExtensionPoint`, `ExtensionOutput`, `AllowedCommand`, widened `PowerKind::Process { allowed_execs }`, `Fact::case_id() -> Option<&CaseId>`, `Fact::ExtensionObserved`, `StoredEntry::check`, `ReplayedWorld::extension_observations`, `telar-store` nullable `case_id` round-trip | ~650 | Unit, `trybuild` A7, and SQLite round-trip + tamper tests green |
| **2** | `telar-powers::process` `ProcessPower::spawn_stdio` -> `GrantedStdioProcess` with explicit argv allowlist, line I/O, per-call timeout, and `stderr` capture on failure | ~550 | `trybuild` A3 compile-fail tests + allow/refuse/timeout/crash process tests green |
| **3** | `telar-scenario::loader` (`config` file loading via `FilesPower`, retained `ScenarioInput::Extension` payload, `StepExpect.extensions`); `telar-scenario::plugin` (`DeclaredPlugin`, `ActiveCall`, single schema-validated frame decoder, `cap:*` refusal, RFC 8785 `InputDigest`); runner live execution + plugin-free replay comparison | ~850 | Full `telar.stdio.v1.schema.json` conformance matrix, BN2 unregistered-point refusal, canary plugin-free replay, and tamper tests green |
| **4** | `telar-cli` `--plugin <ns> --exec <bin> [--arg ...]` parsing, `ProcessPower` grant minting, `FilesPower` sorted directory expansion for scenario directories, and end-to-end CLI tests | ~550 | CLI flag validation, canary `--plugin` run, standalone `telar scenario replay`, and missing-plugin exit `2` tests green |

## 10. Open Questions

- **OQ3 (`telar --version` and directory arguments for `telar-guild` T3):** `telar-guild` T3 depends only on T2 (not T4a), yet T3's binary pin check expects `telar --version` and its CI scripts target scenario directories (`scenarios/core/`), whereas T2's `telar-cli` accepts file paths only and has no `--version` flag. **Recommendation:** Land `telar --version` (printing `telar <package-version>`) as a small prerequisite or in T4a PR 1 so `telar-pin.json` verifies one stable command, and land directory expansion in T4a PR 4 while T3 passes explicit sorted `*.scenario.json` paths.
