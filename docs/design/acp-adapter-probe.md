# ACP Adapter Probe (#544 Part 0)

This report records the host probe of the Claude, Codex, and `agy` ACP adapters and native CLIs for [telar#544](https://github.com/aitoroses/telar/issues/544) Part 0. All probes ran in an isolated scratch git workspace outside any live telar installation trail. Home directory prefixes (`$HOME`) are normalized to `~` throughout so the report contains no local account or machine names.

## Summary and Part 2 Decision

All three adapters passed every check: cross-process `session/load`, per-turn wire token usage (with native transcripts on disk), and native non-interactive CLI resume on the same `sessionId`. No adapter failed `session/load`, so Part 2 does not need the CLI per-turn fallback for any of the three tools.

| Adapter | ACP Entrypoint | `loadSession` | Cross-Process `session/load` | Wire Usage & Cost | Native Transcript | Native CLI Resume (Demonstrated) | Part 2 Transport |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Claude | `@agentclientprotocol/claude-agent-acp` `0.117.1` | `true` | Pass (`CANARY-CLAUDE-7429`) | Primary-model `usage` + all-model `_meta.quota.model_usage` in `session/prompt`; cumulative all-model USD `cost` in `usage_update` | `~/.claude/projects/<encoded-cwd>/<sessionId>.jsonl` | Pass (`claude --resume <id> -p ... --output-format json`) | ACP (`session/new` + `session/load`) |
| Codex | `@agentclientprotocol/codex-acp` `2.14.0` | `true` | Pass (`CANARY-CODEX-8315`) | Per-turn `usage` + `_meta.quota.model_usage` in `session/prompt`; no USD `cost` on wire | `~/.codex/sessions/YYYY/MM/DD/rollout-<ts>-<sessionId>.jsonl` | Pass (`codex exec resume <id> --json ...`) | ACP (`session/new` + `session/load`) |
| agy | `agy acp` (`1.5.29`, built-in) | `true` | Pass (`CANARY-AGY-9153`) | Per-turn `usage` in `session/prompt`; model in `session/new` and `session/load` (`models.currentModelId`); no USD `cost` on wire | `~/.gemini/antigravity-cli/brain/<sessionId>/.system_generated/logs/transcript.jsonl` | Pass (`agy --resume <id> -p ... --output-format json`) | ACP (`session/new` + `session/load`) |

### Implementation Notes for Part 2

1. **History replay during `session/load`**: All three adapters emit `user_message_chunk` and `agent_message_chunk` `session/update` notifications while `session/load` is in flight (before the `session/load` JSON-RPC response resolves). Part 2's ACP client must collect the current turn's output text only from notifications emitted after `session/load` resolves and during `session/prompt`.
2. **Token and cost accounting rule (one path for all three adapters)**:
   - On the ACP wire, every adapter reports `inputTokens` as non-cached input (`inputTokens + cachedReadTokens + cachedWriteTokens + outputTokens == totalTokens`; `thoughtTokens` is included inside `outputTokens` when present).
   - **Claude `usage` vs `_meta.quota.model_usage` scope (resolved from probe evidence)**:
     - `session/prompt` `usage` (and `_meta.quota.token_count`) covers the **primary conversation model only** (`claude-opus-5-5`: `30,660` tokens on Turn 1, `35,999` on Turn 2), matching the native transcript entries verbatim.
     - `session/prompt` `_meta.quota.model_usage` covers **every model invoked during that turn** — the primary model (`claude-opus-5-5`: `30,660`) **plus** auxiliary/background calls made in that turn (`claude-haiku-5-5`: `1,196` input + `16` output = `1,212` tokens on Turn 1, coinciding with `session_info_update` title generation; absent on Turn 2). `_meta.quota.model_usage` is therefore a superset of `usage`, not a breakdown of `usage`.
     - `usage_update.cost.amount` (and CLI `total_cost_usd`) is **cumulative across the entire session for all models** (primary + auxiliary). In the probe session, CLI resume `modelUsage` confirmed `claude-opus-5-5` cumulative tokens (`6` input, `78,650` cache read, `26,548` cache write, `112` output, `$0.2303780`) equal the exact sum of the three transcript turns, and `claude-opus-5-5 ($0.2303780) + claude-haiku-5-5 ($0.0001276) = $0.2305056 == total_cost_usd`. Subtracting Haiku's `$0.0001276` from Turn 1's `$0.1520498` gives Turn 1 Opus `$0.1519222`, and `$0.1519222 + ($0.2017174 - $0.1520498) + ($0.2305056 - $0.2017174) = $0.2303780` exactly.
   - **Part 2 accounting rule**:
     - When `session/prompt` result carries `_meta.quota.model_usage` (Claude and Codex), iterate every entry in `_meta.quota.model_usage`, price each model's `token_count` via the shared pricing table, and sum both tokens and USD cost across entries. Do not treat `_meta.quota.model_usage` as a partition of `usage` and do not combine it with `usage`.
     - When `_meta.quota.model_usage` is absent (`agy`), price `session/prompt` result `usage` using the active model ID returned by `session/new` / `session/load` (`models.currentModelId`, also recorded per turn in `transcript.jsonl`).
     - Do not mix Claude's cumulative `usage_update.cost.amount` with table-priced costs; keep all adapters on the single table-priced path above (recording `usage_update.cost.amount` only as diagnostic metadata if needed).
3. **Interactive attach (`resumeCmd`) for Part 7**:
   - Part 0 demonstrated non-interactive resume (`claude --resume <id> -p ...`, `codex exec resume <id> --json ...`, `agy --resume <id> -p ...`) against the ACP-created session IDs.
   - Interactive TTY attach forms were verified from CLI `--help` output only (not driven interactively in a TTY during Part 0): `claude --resume <sessionId>`, `codex resume <sessionId>`, and `agy --resume <sessionId>` (alias for `agy --conversation <sessionId>`). Part 7 will prove interactive TTY attach end-to-end.

---

## 1. Adapter Discovery and Versions

### Installed CLI Versions and Local Binaries

`$HOME` is normalized to `~` in the command below so the output contains no local account name.

Command:

```sh
for cmd in claude codex agy claude-code-acp claude-agent-acp codex-acp; do
  p=$(which "$cmd" 2>/dev/null | sed "s|^$HOME|~|" || true)
  echo "$cmd: ${p:-NOT FOUND}"
done
claude --version
codex --version
agy --version
```

Observed output:

```text
claude: ~/.local/bin/claude
codex: ~/.local/share/mise/shims/codex
agy: ~/.local/bin/agy
claude-code-acp: NOT FOUND
claude-agent-acp: NOT FOUND
codex-acp: NOT FOUND
2.1.345 (Claude Code)
codex-cli 0.174.0
1.5.29
```

### Upstream ACP Packages and Built-In Entrypoints

Command:

```sh
for pkg in \
  @zed-industries/claude-code-acp \
  @zed-industries/claude-agent-acp \
  @agentclientprotocol/claude-agent-acp \
  @zed-industries/codex-acp \
  @agentclientprotocol/codex-acp; do
  echo -n "$pkg: "
  npm view "$pkg" version deprecated 2>&1 | tr '\n' ' '
  echo ""
done
agy acp --help | head -n 5
```

Observed output:

```text
@zed-industries/claude-code-acp: version = '0.16.2' deprecated = 'This package has been renamed to @agentclientprotocol/claude-agent-acp. Please migrate to continue receiving updates.'
@zed-industries/claude-agent-acp: version = '0.23.1' deprecated = 'This package has been renamed to @agentclientprotocol/claude-agent-acp. Please migrate to continue receiving updates.'
@agentclientprotocol/claude-agent-acp: 0.117.1
@zed-industries/codex-acp: version = '0.16.0' deprecated = 'This package has been replaced by @agentclientprotocol/codex-acp. Please migrate to continue receiving updates.'
@agentclientprotocol/codex-acp: 2.14.0
Usage: agy acp [flags]

Start the Agent Client Protocol (ACP) stdio server
```

### Scratch Installation of npm ACP Adapters

Command:

```sh
SCRATCH=$(mktemp -d)
mkdir -p "$SCRATCH/tools" "$SCRATCH/ws"
git -C "$SCRATCH/ws" init -q
git -C "$SCRATCH/ws" config user.email "probe@example.com"
git -C "$SCRATCH/ws" config user.name "Probe"
echo "probe" > "$SCRATCH/ws/README.md"
git -C "$SCRATCH/ws" add README.md
git -C "$SCRATCH/ws" commit -q -m "init"
(cd "$SCRATCH/tools" && npm init -y >/dev/null && npm install --no-audit --no-fund @agentclientprotocol/claude-agent-acp@0.117.1 @agentclientprotocol/codex-acp@2.14.0)
"$SCRATCH/tools/node_modules/.bin/claude-agent-acp" --version
"$SCRATCH/tools/node_modules/.bin/codex-acp" --version
```

Observed output:

```text
added 124 packages in 19s
0.117.1
@agentclientprotocol/codex-acp 2.14.0
```

---

## 2. Probe Protocol and Helper

Each adapter was driven in `$SCRATCH/ws` across two separate adapter processes:

1. **Process 1 (`--mode new`)**: `initialize` -> `session/new` -> `session/prompt` (with canary token) -> close stdin and wait for clean exit.
2. **Process 2 (`--mode load`)**: `initialize` -> `session/load` (with Process 1's `sessionId`) -> `session/prompt` (asking for the canary token) -> close stdin and wait for clean exit.

Create the exact probe helper used for all six ACP runs:

```sh
cat <<'EOF' > "$SCRATCH/acp-probe.mjs"
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";

const args = process.argv.slice(2);
function getArg(name, def) {
  const idx = args.indexOf(name);
  if (idx === -1) return def;
  return args[idx + 1];
}
const sepIdx = args.indexOf("--");
if (sepIdx === -1) {
  console.error("Usage: node acp-probe.mjs --mode <new|load> --cwd <dir> --prompt <text> [--session-id <id>] [--log <file>] [--timeout <ms>] -- <cmd> [args...]");
  process.exit(2);
}

const mode = getArg("--mode", "new");
const cwd = getArg("--cwd", process.cwd());
const promptText = getArg("--prompt", "Reply with OK");
const sessionIdArg = getArg("--session-id", null);
const logFile = getArg("--log", null);
const timeoutMs = Number(getArg("--timeout", "120000"));
const cmd = args[sepIdx + 1];
const cmdArgs = args.slice(sepIdx + 2);

const events = [];
function logEvent(dir, data) {
  const rec = { ts: new Date().toISOString(), dir, data };
  events.push(rec);
  if (dir === "stderr") {
    process.stderr.write(`[stderr] ${data}\n`);
  }
}

const child = spawn(cmd, cmdArgs, {
  cwd,
  stdio: ["pipe", "pipe", "pipe"],
  env: { ...process.env },
});

let nextId = 1;
const pending = new Map();

function sendRequest(method, params) {
  const id = nextId++;
  const msg = { jsonrpc: "2.0", id, method, params };
  logEvent("tx", msg);
  child.stdin.write(JSON.stringify(msg) + "\n");
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(new Error(`Timeout waiting for response to ${method} (id=${id})`));
    }, timeoutMs);
    pending.set(id, { resolve, reject, timer, method });
  });
}

function sendResponse(id, result) {
  const msg = { jsonrpc: "2.0", id, result };
  logEvent("tx", msg);
  child.stdin.write(JSON.stringify(msg) + "\n");
}

const rlOut = createInterface({ input: child.stdout });
rlOut.on("line", (line) => {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    logEvent("stdout-raw", line);
    return;
  }
  logEvent("rx", msg);
  if (msg.id !== undefined && msg.method !== undefined) {
    if (msg.method === "session/request_permission") {
      const options = msg.params?.options ?? [];
      const allow = options.find((o) => o.kind === "allow_once") ?? options[0];
      sendResponse(msg.id, { outcome: allow ? { outcome: "selected", optionId: allow.optionId } : { outcome: "cancelled" } });
    } else {
      const errMsg = { jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: `Method not implemented by probe: ${msg.method}` } };
      logEvent("tx", errMsg);
      child.stdin.write(JSON.stringify(errMsg) + "\n");
    }
    return;
  }
  if (msg.id !== undefined && pending.has(msg.id)) {
    const entry = pending.get(msg.id);
    clearTimeout(entry.timer);
    pending.delete(msg.id);
    if (msg.error) {
      entry.reject(Object.assign(new Error(msg.error.message || "RPC error"), { rpcError: msg.error }));
    } else {
      entry.resolve(msg.result);
    }
  }
});

const rlErr = createInterface({ input: child.stderr });
rlErr.on("line", (line) => {
  logEvent("stderr", line);
});

child.on("exit", (code, signal) => {
  logEvent("exit", { code, signal });
  for (const [id, entry] of pending) {
    clearTimeout(entry.timer);
    entry.reject(new Error(`Child exited (${code}/${signal}) while waiting for ${entry.method} (id=${id})`));
  }
  pending.clear();
});

async function main() {
  const summary = { mode, cmd, cmdArgs, cwd };
  try {
    const initRes = await sendRequest("initialize", {
      protocolVersion: 1,
      clientCapabilities: {
        fs: { readTextFile: false, writeTextFile: false },
        terminal: false,
      },
      clientInfo: { name: "telar-acp-probe", version: "0.1.0" },
    });
    summary.initialize = initRes;

    let sessionId = sessionIdArg;
    if (mode === "new") {
      const newRes = await sendRequest("session/new", {
        cwd,
        mcpServers: [],
      });
      summary.sessionNew = newRes;
      sessionId = newRes.sessionId;
    } else if (mode === "load") {
      const loadRes = await sendRequest("session/load", {
        sessionId,
        cwd,
        mcpServers: [],
      });
      summary.sessionLoad = loadRes;
    } else {
      throw new Error(`Unknown mode: ${mode}`);
    }
    summary.sessionId = sessionId;

    const promptRes = await sendRequest("session/prompt", {
      sessionId,
      prompt: [{ type: "text", text: promptText }],
    });
    summary.sessionPrompt = promptRes;
  } catch (err) {
    summary.error = { message: err.message, rpcError: err.rpcError ?? null };
  } finally {
    child.stdin.end();
    await new Promise((resolve) => {
      const t = setTimeout(() => {
        child.kill("SIGTERM");
        setTimeout(() => {
          child.kill("SIGKILL");
          resolve();
        }, 2000);
      }, 3000);
      child.once("exit", () => {
        clearTimeout(t);
        resolve();
      });
    });

    const updates = events.filter((e) => e.dir === "rx" && e.data?.method === "session/update").map((e) => e.data.params);
    const agentText = updates
      .filter((u) => u?.update?.sessionUpdate === "agent_message_chunk")
      .map((u) => u.update.content?.text ?? "")
      .join("");
    const updateTypes = [...new Set(updates.map((u) => u?.update?.sessionUpdate))];
    const usageUpdates = updates.filter((u) =>
      JSON.stringify(u).toLowerCase().match(/usage|cost|token/)
    );
    summary.agentText = agentText;
    summary.updateTypes = updateTypes;
    summary.usageUpdates = usageUpdates;
    summary.stderrLines = events.filter((e) => e.dir === "stderr").map((e) => e.data);

    if (logFile) {
      writeFileSync(logFile, JSON.stringify({ summary, events }, null, 2));
    }
    console.log(JSON.stringify(summary, null, 2));
    if (summary.error) process.exit(1);
  }
}

main();
EOF
```

---

## 3. Claude (`@agentclientprotocol/claude-agent-acp` `0.117.1` / `claude` `2.1.345`)

### Question A — Cross-Process `session/load`: PASS

Process 1 command:

```sh
node "$SCRATCH/acp-probe.mjs" \
  --mode new \
  --cwd "$SCRATCH/ws" \
  --prompt "Remember the exact canary token CANARY-CLAUDE-7429. Reply with only OK." \
  --log "$SCRATCH/claude-p1.json" \
  -- "$SCRATCH/tools/node_modules/.bin/claude-agent-acp"
```

Observed Process 1 responses (abridged to key fields):

```json
{
  "initialize": {
    "protocolVersion": 1,
    "agentInfo": {
      "name": "@agentclientprotocol/claude-agent-acp",
      "title": "Claude Agent",
      "version": "0.117.1"
    },
    "agentCapabilities": {
      "loadSession": true,
      "sessionCapabilities": {
        "resume": {},
        "list": {},
        "close": {},
        "delete": {},
        "fork": {}
      }
    }
  },
  "sessionNew": {
    "sessionId": "7371b94b-b853-4265-9548-38ca8943f3ed"
  },
  "agentText": "OK"
}
```

Process 2 command:

```sh
CLAUDE_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/claude-p1.json")
node "$SCRATCH/acp-probe.mjs" \
  --mode load \
  --session-id "$CLAUDE_SESSION_ID" \
  --cwd "$SCRATCH/ws" \
  --prompt "What exact canary token did I ask you to remember? Reply with only the token." \
  --log "$SCRATCH/claude-p2.json" \
  -- "$SCRATCH/tools/node_modules/.bin/claude-agent-acp"
```

Observed Process 2 RPC sequence:

```text
TX initialize (id=1)
RX response id=1 keys=protocolVersion,agentCapabilities,agentInfo,authMethods,_meta
TX session/load (id=2)
  RX update[session/load]: user_message_chunk
  RX update[session/load]: agent_message_chunk text="OK"
RX response id=2 keys=sessionId,modes,configOptions
TX session/prompt (id=3)
  RX update[session/prompt]: usage_update
  RX update[session/prompt]: agent_message_chunk text="C"
  RX update[session/prompt]: agent_message_chunk text="ANARY-CLAU"
  RX update[session/prompt]: agent_message_chunk text="DE-7429"
  RX update[session/prompt]: usage_update
  RX update[session/prompt]: usage_update
  RX update[session/prompt]: usage_update
RX response id=3 keys=stopReason,usage,_meta
During session/load agent_message_chunk: "OK"
During session/prompt agent_message_chunk: "CANARY-CLAUDE-7429"
```

### Question B — Usage / Cost Visibility: PASS (ACP Wire and Native Transcript)

Observed `session/prompt` result (Process 1):

```json
{
  "stopReason": "end_turn",
  "usage": {
    "inputTokens": 2,
    "outputTokens": 80,
    "cachedReadTokens": 12091,
    "cachedWriteTokens": 18487,
    "totalTokens": 30660
  },
  "_meta": {
    "quota": {
      "token_count": {
        "totalTokens": 30660,
        "inputTokens": 2,
        "cachedInputTokens": 12091,
        "cachedWriteTokens": 18487,
        "outputTokens": 80,
        "reasoningOutputTokens": 0
      },
      "model_usage": [
        {
          "model": "claude-haiku-5-5",
          "token_count": {
            "totalTokens": 1212,
            "inputTokens": 1196,
            "cachedInputTokens": 0,
            "cachedWriteTokens": 0,
            "outputTokens": 16,
            "reasoningOutputTokens": 0
          }
        },
        {
          "model": "claude-opus-5-5",
          "token_count": {
            "totalTokens": 30660,
            "inputTokens": 2,
            "cachedInputTokens": 12091,
            "cachedWriteTokens": 18487,
            "outputTokens": 80,
            "reasoningOutputTokens": 0
          }
        }
      ]
    }
  }
}
```

Observed `session/prompt` result (Process 2):

```json
{
  "stopReason": "end_turn",
  "usage": {
    "inputTokens": 2,
    "outputTokens": 16,
    "cachedReadTokens": 30578,
    "cachedWriteTokens": 5403,
    "totalTokens": 35999
  },
  "_meta": {
    "quota": {
      "token_count": {
        "totalTokens": 35999,
        "inputTokens": 2,
        "cachedInputTokens": 30578,
        "cachedWriteTokens": 5403,
        "outputTokens": 16,
        "reasoningOutputTokens": 0
      },
      "model_usage": [
        {
          "model": "claude-opus-5-5",
          "token_count": {
            "totalTokens": 35999,
            "inputTokens": 2,
            "cachedInputTokens": 30578,
            "cachedWriteTokens": 5403,
            "outputTokens": 16,
            "reasoningOutputTokens": 0
          }
        }
      ]
    }
  }
}
```

Observed final `usage_update` notifications (cumulative all-model USD session cost):

```json
{
  "p1_last_usage_update": {
    "sessionUpdate": "usage_update",
    "used": 30660,
    "size": 1000000,
    "cost": { "amount": 0.1520498, "currency": "USD" },
    "_meta": { "_claude/origin": { "kind": "human" }, "_claude/model": "claude-opus-5-5" }
  },
  "p2_last_usage_update": {
    "sessionUpdate": "usage_update",
    "used": 35999,
    "size": 1000000,
    "cost": { "amount": 0.20171740000000002, "currency": "USD" },
    "_meta": { "_claude/origin": { "kind": "human" }, "_claude/model": "claude-opus-5-5" }
  }
}
```

Native transcript check:

```sh
CLAUDE_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/claude-p1.json")
TRANSCRIPT=$(find ~/.claude/projects -name "${CLAUDE_SESSION_ID}.jsonl" | head -n 1)
grep -m 1 '"usage"' "$TRANSCRIPT"
```

Observed path pattern and usage snippet:

- Path pattern: `~/.claude/projects/<encoded-cwd>/<sessionId>.jsonl`
- All assistant entries in the transcript carry `"model": "claude-opus-5-5"` (matching `session/prompt` `usage` verbatim on Turns 1, 2, and 3); the `claude-haiku-5-5` auxiliary call (`1,212` tokens, `$0.0001276`) does not appear as a conversation transcript message and is reported in `_meta.quota.model_usage` and cumulative session cost (`usage_update.cost.amount` / CLI `modelUsage`).

```json
{
  "message": {
    "model": "claude-opus-5-5",
    "role": "assistant",
    "stop_reason": "end_turn",
    "usage": {
      "input_tokens": 2,
      "cache_creation_input_tokens": 18487,
      "cache_read_input_tokens": 12091,
      "output_tokens": 80,
      "output_tokens_details": { "thinking_tokens": 76 }
    }
  }
}
```

### Question C — Native CLI Resume: PASS

Demonstrated non-interactive resume command:

```sh
CLAUDE_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/claude-p1.json")
(cd "$SCRATCH/ws" && claude --resume "$CLAUDE_SESSION_ID" \
  -p "Repeat the exact canary token from earlier. Reply with only the token." \
  --output-format json)
```

Observed output (key fields from the single JSON result line, including cumulative `modelUsage`):

```json
{
  "type": "result",
  "subtype": "success",
  "is_error": false,
  "session_id": "7371b94b-b853-4265-9548-38ca8943f3ed",
  "result": "CANARY-CLAUDE-7429",
  "stop_reason": "end_turn",
  "total_cost_usd": 0.23050560000000003,
  "usage": {
    "input_tokens": 2,
    "cache_creation_input_tokens": 2658,
    "cache_read_input_tokens": 35981,
    "output_tokens": 16
  },
  "modelUsage": {
    "claude-haiku-5-5": {
      "inputTokens": 1196,
      "outputTokens": 16,
      "cacheReadInputTokens": 0,
      "cacheCreationInputTokens": 0,
      "costUSD": 0.0001276
    },
    "claude-opus-5-5": {
      "inputTokens": 6,
      "outputTokens": 112,
      "thinkingTokens": 76,
      "cacheReadInputTokens": 78650,
      "cacheCreationInputTokens": 26548,
      "costUSD": 0.23037800000000003
    }
  }
}
```

Interactive form `claude --resume <sessionId>` (without `-p`) was checked via `claude --help` only (not TTY-driven in Part 0).

---

## 4. Codex (`@agentclientprotocol/codex-acp` `2.14.0` / `codex` `0.174.0`)

### Question A — Cross-Process `session/load`: PASS

Process 1 command:

```sh
node "$SCRATCH/acp-probe.mjs" \
  --mode new \
  --cwd "$SCRATCH/ws" \
  --prompt "Remember the exact canary token CANARY-CODEX-8315. Reply with only OK." \
  --log "$SCRATCH/codex-p1.json" \
  -- "$SCRATCH/tools/node_modules/.bin/codex-acp"
```

Observed Process 1 responses (abridged to key fields):

```json
{
  "initialize": {
    "protocolVersion": 1,
    "agentInfo": {
      "name": "@agentclientprotocol/codex-acp",
      "title": "Codex",
      "version": "2.14.0"
    },
    "agentCapabilities": {
      "loadSession": true,
      "sessionCapabilities": {
        "resume": {},
        "list": {},
        "close": {},
        "delete": {},
        "fork": {}
      }
    }
  },
  "sessionNew": {
    "sessionId": "01a26662-c757-78b2-9520-b344bbe1be1a"
  },
  "agentText": "OK"
}
```

Process 2 command:

```sh
CODEX_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/codex-p1.json")
node "$SCRATCH/acp-probe.mjs" \
  --mode load \
  --session-id "$CODEX_SESSION_ID" \
  --cwd "$SCRATCH/ws" \
  --prompt "What exact canary token did I ask you to remember? Reply with only the token." \
  --log "$SCRATCH/codex-p2.json" \
  -- "$SCRATCH/tools/node_modules/.bin/codex-acp"
```

Observed Process 2 RPC sequence:

```text
TX initialize (id=1)
RX response id=1 keys=protocolVersion,agentInfo,agentCapabilities,authMethods,_meta
TX session/load (id=2)
  RX update[session/load]: user_message_chunk
  RX update[session/load]: agent_message_chunk text="OK"
RX response id=2 keys=models,modes,configOptions
TX session/prompt (id=3)
  RX update[session/prompt]: usage_update
  RX update[session/prompt]: agent_message_chunk text="CAN"
  RX update[session/prompt]: agent_message_chunk text="ARY"
  RX update[session/prompt]: agent_message_chunk text="-C"
  RX update[session/prompt]: agent_message_chunk text="ODE"
  RX update[session/prompt]: agent_message_chunk text="X"
  RX update[session/prompt]: agent_message_chunk text="-"
  RX update[session/prompt]: agent_message_chunk text="831"
  RX update[session/prompt]: agent_message_chunk text="5"
  RX update[session/prompt]: usage_update
RX response id=3 keys=stopReason,usage,_meta
During session/load agent_message_chunk: "OK"
During session/prompt agent_message_chunk: "CANARY-CODEX-8315"
sessionLoad.models?.currentModelId: gpt-6.2-sol[low]
```

### Question B — Usage / Cost Visibility: PASS (Tokens + Model on ACP Wire; Transcript on Disk; No USD Cost on Wire)

Observed `session/prompt` result (Process 1):

```json
{
  "stopReason": "end_turn",
  "usage": {
    "totalTokens": 15958,
    "inputTokens": 4561,
    "cachedReadTokens": 11392,
    "cachedWriteTokens": 0,
    "outputTokens": 5,
    "thoughtTokens": 0
  },
  "_meta": {
    "quota": {
      "token_count": {
        "totalTokens": 15958,
        "inputTokens": 4561,
        "cachedInputTokens": 11392,
        "cacheWriteInputTokens": 0,
        "outputTokens": 5,
        "reasoningOutputTokens": 0
      },
      "model_usage": [
        {
          "model": "gpt-6.2-sol",
          "token_count": {
            "totalTokens": 15958,
            "inputTokens": 4561,
            "cachedInputTokens": 11392,
            "cacheWriteInputTokens": 0,
            "outputTokens": 5,
            "reasoningOutputTokens": 0
          }
        }
      ]
    }
  }
}
```

Observed `session/prompt` result (Process 2):

```json
{
  "stopReason": "end_turn",
  "usage": {
    "totalTokens": 17655,
    "inputTokens": 1899,
    "cachedReadTokens": 15744,
    "cachedWriteTokens": 0,
    "outputTokens": 12,
    "thoughtTokens": 0
  },
  "_meta": {
    "quota": {
      "token_count": {
        "totalTokens": 17655,
        "inputTokens": 1899,
        "cachedInputTokens": 15744,
        "cacheWriteInputTokens": 0,
        "outputTokens": 12,
        "reasoningOutputTokens": 0
      },
      "model_usage": [
        {
          "model": "gpt-6.2-sol",
          "token_count": {
            "totalTokens": 17655,
            "inputTokens": 1899,
            "cachedInputTokens": 15744,
            "cacheWriteInputTokens": 0,
            "outputTokens": 12,
            "reasoningOutputTokens": 0
          }
        }
      ]
    }
  }
}
```

Observed `usage_update` notifications contain context window fill only (`used`, `size`) and no USD `cost`:

```json
{ "sessionUpdate": "usage_update", "used": 17655, "size": 475000 }
```

Native transcript check:

```sh
CODEX_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/codex-p1.json")
TRANSCRIPT=$(find ~/.codex/sessions -name "*${CODEX_SESSION_ID}*" | head -n 1)
grep -m 2 '"token_count"' "$TRANSCRIPT"
```

Observed path pattern and `token_count` events:

- Path pattern: `~/.codex/sessions/YYYY/MM/DD/rollout-<timestamp>-<sessionId>.jsonl`
- Note: on the ACP wire `usage.inputTokens` (`1899`) excludes `cachedReadTokens` (`15744`), whereas in the native rollout JSONL `last_token_usage.input_tokens` (`17643`) includes `cached_input_tokens` (`15744`).

```json
{
  "timestamp": "2026-12-11T18:35:00.773Z",
  "type": "event_msg",
  "payload": {
    "type": "token_count",
    "info": {
      "total_token_usage": {
        "input_tokens": 33596,
        "cached_input_tokens": 27136,
        "cache_write_input_tokens": 0,
        "output_tokens": 17,
        "reasoning_output_tokens": 0,
        "total_tokens": 33613
      },
      "last_token_usage": {
        "input_tokens": 17643,
        "cached_input_tokens": 15744,
        "cache_write_input_tokens": 0,
        "output_tokens": 12,
        "reasoning_output_tokens": 0,
        "total_tokens": 17655
      },
      "model_context_window": 475000
    }
  }
}
```

### Question C — Native CLI Resume: PASS

Demonstrated non-interactive resume command:

```sh
CODEX_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/codex-p1.json")
(cd "$SCRATCH/ws" && codex exec resume "$CODEX_SESSION_ID" \
  --json "Repeat the exact canary token from earlier. Reply with only the token.")
```

Observed output:

```json
{"type":"thread.started","thread_id":"01a26662-c757-78b2-9520-b344bbe1be1a"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"CANARY-CODEX-8315"}}
{"type":"turn.completed","usage":{"input_tokens":67504,"cached_input_tokens":44672,"cache_write_input_tokens":0,"output_tokens":29,"reasoning_output_tokens":0}}
```

Interactive form `codex resume <SESSION_ID>` was checked via `codex resume --help` only (not run interactively against the session in Part 0).

---

## 5. agy (`agy acp` `1.5.29` / `agy` `1.5.29`)

### Question A — Cross-Process `session/load`: PASS

Process 1 command:

```sh
node "$SCRATCH/acp-probe.mjs" \
  --mode new \
  --cwd "$SCRATCH/ws" \
  --prompt "Remember the exact canary token CANARY-AGY-9153. Reply with only OK." \
  --log "$SCRATCH/agy-p1.json" \
  -- agy acp
```

Observed Process 1 responses (abridged to key fields):

```json
{
  "initialize": {
    "protocolVersion": 1,
    "agentInfo": {
      "name": "Antigravity ACP Server",
      "version": "1.5.29"
    },
    "agentCapabilities": {
      "loadSession": true,
      "sessionCapabilities": {
        "resume": {},
        "close": {},
        "load": {},
        "list": {},
        "additionalDirectories": {},
        "fork": {}
      }
    }
  },
  "sessionNew": {
    "sessionId": "88a5e065-7361-4449-8e32-df2b6898ca93",
    "models": {
      "currentModelId": "gemini-4-neon-high"
    }
  },
  "agentText": "OK"
}
```

Process 2 command:

```sh
AGY_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/agy-p1.json")
node "$SCRATCH/acp-probe.mjs" \
  --mode load \
  --session-id "$AGY_SESSION_ID" \
  --cwd "$SCRATCH/ws" \
  --prompt "What exact canary token did I ask you to remember? Reply with only the token." \
  --log "$SCRATCH/agy-p2.json" \
  -- agy acp
```

Observed Process 2 RPC sequence:

```text
TX initialize (id=1)
RX response id=1 keys=protocolVersion,agentCapabilities,agentInfo,authMethods
TX session/load (id=2)
  RX update[session/load]: user_message_chunk
  RX update[session/load]: agent_message_chunk text="OK"
RX response id=2 keys=sessionId,models,modes,configOptions,_meta
TX session/prompt (id=3)
  RX update[session/prompt]: usage_update
  RX update[session/prompt]: agent_message_chunk text="CANARY-AGY-9153"
  RX update[session/prompt]: usage_update
RX response id=3 keys=stopReason,usage
During session/load agent_message_chunk: "OK"
During session/prompt agent_message_chunk: "CANARY-AGY-9153"
sessionLoad.models?.currentModelId: gemini-4-neon-high
```

### Question B — Usage / Cost Visibility: PASS (Tokens on ACP Wire; Model on `session/new` & `session/load` and Transcript; No USD Cost on Wire)

Observed `session/prompt` result (Process 1):

```json
{
  "stopReason": "end_turn",
  "usage": {
    "inputTokens": 12699,
    "outputTokens": 43,
    "cachedReadTokens": 0,
    "cachedWriteTokens": 0,
    "thoughtTokens": 41,
    "totalTokens": 12742
  }
}
```

Observed `session/prompt` result (Process 2):

```json
{
  "stopReason": "end_turn",
  "usage": {
    "inputTokens": 2475,
    "outputTokens": 44,
    "cachedReadTokens": 10487,
    "cachedWriteTokens": 0,
    "thoughtTokens": 33,
    "totalTokens": 13006
  }
}
```

Observed `usage_update` notifications contain context window fill only (`used`, `size`) and no USD `cost`:

```json
{ "sessionUpdate": "usage_update", "used": 13006, "size": 1048576 }
```

Native transcript check:

```sh
AGY_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/agy-p1.json")
ls -la ~/.gemini/antigravity-cli/brain/"$AGY_SESSION_ID"/.system_generated/logs/
cat ~/.gemini/antigravity-cli/brain/"$AGY_SESSION_ID"/.system_generated/logs/transcript.jsonl
```

Observed path pattern and model response lines:

- Path pattern: `~/.gemini/antigravity-cli/brain/<sessionId>/.system_generated/logs/transcript.jsonl`

```json
{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-11T18:35:25Z","model":"gemini-4-neon-high","input_tokens":12699,"cache_read_tokens":0,"output_tokens":43,"content":"OK"}
{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-11T18:35:49Z","model":"gemini-4-neon-high","input_tokens":2475,"cache_read_tokens":10487,"output_tokens":44,"content":"CANARY-AGY-9153"}
```

### Question C — Native CLI Resume: PASS

Demonstrated non-interactive resume command:

```sh
AGY_SESSION_ID=$(jq -er '.summary.sessionId' "$SCRATCH/agy-p1.json")
(cd "$SCRATCH/ws" && agy --resume "$AGY_SESSION_ID" \
  -p "Repeat the exact canary token from earlier. Reply with only the token." \
  --output-format json)
```

Observed output:

```json
{"conversation_id":"88a5e065-7361-4449-8e32-df2b6898ca93","status":"SUCCESS","response":"CANARY-AGY-9153\n","duration_seconds":33.386895145,"num_turns":3,"usage":{"input_tokens":29109,"output_tokens":132,"thinking_tokens":108,"cache_read_tokens":10487,"total_tokens":29241}}
```

Interactive form `agy --resume <sessionId>` (without `-p`) was checked via `agy --help` only (not TTY-driven in Part 0).
