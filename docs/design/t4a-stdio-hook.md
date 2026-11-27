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
    step_index: u64,
    point: String,
    input_digest: Sha256Hex, // SHA-256 of RFC 8785 canonical JSON of { input, scenarioConfig }
    extensions: BTreeMap<String, serde_json::Value>,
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
