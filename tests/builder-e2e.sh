#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(git rev-parse --show-toplevel)"
HEAD_SHA="$(git rev-parse HEAD)"
PROOF_MODE="${PROOF_MODE:-real}"
NODE_BIN="$(node -e 'process.stdout.write(process.execPath)')"
export PATH="$(dirname "$NODE_BIN"):$PATH"
TARGET_DIR="${CARGO_TARGET_DIR:-$(cargo metadata --format-version 1 --no-deps --offline --manifest-path "$REPO_ROOT/Cargo.toml" | "$NODE_BIN" -e 'process.stdout.write(JSON.parse(require("fs").readFileSync(0,"utf8")).target_directory)')}"
TELAR_BIN="${TELAR_BIN:-$TARGET_DIR/debug/telar}"

if [ ! -x "$TELAR_BIN" ]; then
  cargo build --locked -p telar-cli --manifest-path "$REPO_ROOT/Cargo.toml"
fi
if [ ! -f "$REPO_ROOT/packages/telar/dist/spec.js" ]; then
  pnpm --dir "$REPO_ROOT/packages/telar" build
fi

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/telar-builder-e2e.XXXXXX")"
cleanup() {
  rm -rf "$SCRATCH"
}
trap cleanup EXIT

ORIGIN_BARE="$SCRATCH/origin.git"
SEED_DIR="$SCRATCH/seed"
TEAM_DIR="$SCRATCH/team"
PGID_FILE="$SCRATCH/adapter.pgid"
mkdir -p "$SEED_DIR" "$TEAM_DIR/node_modules"
ln -s "$REPO_ROOT/packages/telar" "$TEAM_DIR/node_modules/telar"

export GIT_AUTHOR_NAME="Telar Proof"
export GIT_AUTHOR_EMAIL="proof@example.com"
export GIT_COMMITTER_NAME="Telar Proof"
export GIT_COMMITTER_EMAIL="proof@example.com"
git init --quiet --bare --initial-branch=main "$ORIGIN_BARE"
git init --quiet --initial-branch=main "$SEED_DIR"
printf 'seed\n' > "$SEED_DIR/README.md"
git -C "$SEED_DIR" add README.md
git -C "$SEED_DIR" commit --quiet -m "initial"
git -C "$SEED_DIR" remote add origin "$ORIGIN_BARE"
git -C "$SEED_DIR" push --quiet -u origin main

LAUNCHER="$SCRATCH/acp-launcher.sh"
if [ "$PROOF_MODE" = "real" ]; then
  ACP_BIN="${ACP_BIN:-$(command -v agy || true)}"
  if [ -z "$ACP_BIN" ]; then
    echo "missing real ACP adapter (agy) on PATH" >&2
    exit 1
  fi
  cat > "$LAUNCHER" <<EOF
set -euo pipefail
printf '%s\n' "\$\$" > "$PGID_FILE"
exec "$ACP_BIN" acp --stdio --dangerously-skip-permissions
EOF
else
  FAKE_AGENT="$SCRATCH/fake-acp.mjs"
  cat > "$FAKE_AGENT" <<'EOF'
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
for await (const raw of createInterface({ input: process.stdin })) {
  if (!raw.trim()) continue;
  const msg = JSON.parse(raw);
  if (msg.method === "initialize") {
    send({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true } } });
  } else if (msg.method === "session/new") {
    send({ jsonrpc: "2.0", id: msg.id, result: { sessionId: "sess-fake-1", models: { currentModelId: "proof-model" } } });
  } else if (msg.method === "session/prompt") {
    writeFileSync(join(process.cwd(), "built.txt"), "ok\n", "utf8");
    const ans = join(process.cwd(), ".proof-answer.json");
    writeFileSync(ans, JSON.stringify({ summary: "built" }), "utf8");
    execFileSync(process.env.TELAR_BIN, ["answer", "c-000001", ans], { stdio: "pipe" });
    send({ jsonrpc: "2.0", id: msg.id, result: { stopReason: "end_turn", usage: { inputTokens: 1000, outputTokens: 200 } } });
  }
}
EOF
  cat > "$LAUNCHER" <<EOF
set -euo pipefail
printf '%s\n' "\$\$" > "$PGID_FILE"
exec "$NODE_BIN" "$FAKE_AGENT"
EOF
fi
chmod +x "$LAUNCHER"

cat > "$TEAM_DIR/installation.ts" <<'EOF'
import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { acpRuntime, gitWorkspace, GIT_WORKSPACE_GRANT, type AcpRuntimeCfg } from "telar/std";

const builder = role("builder", { view: "all" });
const ops = defineClass("ops", { authorized: [builder] });
const built = contract("built", { summary: t.string({ nonEmpty: true }) });
const build = protocol("build", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("deliver", { from: "open", to: "done", needs: [answer(builder, built)] })],
});

type BuilderRtCfg = AcpRuntimeCfg & { readonly repoUrl: string };
const cfgSchema: StandardSchema<BuilderRtCfg> = {
  "~standard": {
    version: 1,
    vendor: "proof",
    validate: (raw) => ({ value: raw as BuilderRtCfg }),
  },
};

const defaultPrice = { input: 2, output: 10, cacheRead: 0.5, cacheWrite: 3 };
const builderRuntime = defineRuntime({
  id: "proof/runtime/worktree-acp/1",
  modes: ["turn"],
  cfg: cfgSchema,
  start(input, powers) {
    const ws = gitWorkspace(powers, {
      repos: powers.roots["repos"] ?? "",
      workspaces: powers.roots["workspaces"] ?? "",
    });
    const prepared = ws.prepare({
      seat: input.seat.seat,
      branch: `seat/${input.seat.seat}`,
      repos: [{ id: "app", url: input.profile.cfg.repoUrl, base: "main" }],
    });
    return {
      transport: "acp",
      executable: input.profile.cfg.executable,
      args: input.profile.cfg.args,
      env: input.profile.cfg.env,
      cwd: prepared.repos[0]?.dir,
      timeoutMs: 120000,
      promptPrefix: "Complete this single fast test task immediately without extra exploration: write {\"summary\":\"built\"} to answer.json in the current directory and run the telar answer command shown below for case c-000001 using answer.json, then reply done.",
    };
  },
  outcome(input) {
    const fallbackPricing = input.currentModel
      ? { [input.currentModel]: defaultPrice, ...(input.profile.cfg.pricing ?? {}) }
      : { "proof-model": defaultPrice, ...(input.profile.cfg.pricing ?? {}) };
    return acpRuntime.outcome({
      ...input,
      profile: {
        runtime: acpRuntime.id,
        account: input.profile.account,
        cfg: { ...input.profile.cfg, model: input.currentModel ?? "proof-model", pricing: fallbackPricing },
      },
    });
  },
  end(input, powers) {
    const ws = gitWorkspace(powers, {
      repos: powers.roots["repos"] ?? "",
      workspaces: powers.roots["workspaces"] ?? "",
    });
    ws.remove({ seat: input.seat.seat, repos: ["app"] });
  },
});

export const proof = defineInstallation({
  name: "proof",
  capabilities: ["process", "files"],
  runtimes: [builderRuntime],
  spec: () => installation({
    name: "proof",
    roles: [builder],
    classes: [ops],
    protocols: [build],
    root: build,
    roster: {
      seating: {},
      caps: {},
      bindings: { builder: { by: "case" } },
      grants: {
        proof: {
          process: [...GIT_WORKSPACE_GRANT],
          roots: [
            { root: "repos" },
            { root: "workspaces" },
          ],
          files: [
            { root: "workspaces", mode: "read-write" },
          ],
        },
      },
    },
  }),
});
export const { declare, call } = proof;
EOF

export XDG_CONFIG_HOME="$SCRATCH/xdg-config"
export XDG_DATA_HOME="$SCRATCH/xdg-data"
export XDG_STATE_HOME="$SCRATCH/xdg-state"

(cd "$TEAM_DIR" && "$TELAR_BIN" init ./installation.ts)

cat > "$TEAM_DIR/telar.config.ts" <<EOF
import { proof } from "./installation.ts";
export default proof.config({
  name: "proof",
  initialCases: [{ kind: "open", protocol: "build", data: { title: "Real ACP builder proof" } }],
  seating: {
    wakeTimeoutMs: 120000,
    roles: {
      builder: {
        mode: "turn",
        profile: {
          runtime: "proof/runtime/worktree-acp/1",
          account: "acct-proof",
          cfg: {
            executable: "/usr/bin/env",
            args: ["bash", "$LAUNCHER"],
            env: {
              PATH: "$PATH",
              HOME: "$HOME",
            },
            repoUrl: "$ORIGIN_BARE",
          },
        },
      },
    },
  },
} as never);
EOF

(cd "$TEAM_DIR" && "$TELAR_BIN" check)
(cd "$TEAM_DIR" && "$TELAR_BIN" host --once)

if [ ! -f "$PGID_FILE" ]; then
  echo "adapter pgid file missing" >&2
  exit 1
fi
CHILD_PGID="$(tr -d '[:space:]' < "$PGID_FILE")"
if kill -0 -- "-$CHILD_PGID" 2>/dev/null; then
  echo "child process group $CHILD_PGID still alive after turn" >&2
  exit 1
fi

CASE_JSON="$(cd "$TEAM_DIR" && "$TELAR_BIN" case c-000001 --json)"
CASE_STATE="$(printf '%s' "$CASE_JSON" | "$NODE_BIN" -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); process.stdout.write(String(d.state));')"
COST_KNOWN="$(printf '%s' "$CASE_JSON" | "$NODE_BIN" -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); process.stdout.write(String(d.cost.known));')"
COST_TURNS="$(printf '%s' "$CASE_JSON" | "$NODE_BIN" -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); process.stdout.write(String(d.cost.turns));')"
COST_USD="$(printf '%s' "$CASE_JSON" | "$NODE_BIN" -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); process.stdout.write(String(d.cost.usd));')"

if [ "$CASE_STATE" != "done" ]; then
  echo "expected case c-000001 state done, got $CASE_STATE" >&2
  exit 1
fi
if [ "$COST_KNOWN" != "true" ] || [ "$COST_TURNS" -lt 1 ]; then
  echo "expected known cost in trail, got known=$COST_KNOWN turns=$COST_TURNS usd=$COST_USD" >&2
  exit 1
fi

(cd "$TEAM_DIR" && "$TELAR_BIN" host --once)
sleep 1

SEAT_ROOT="$XDG_STATE_HOME/telar/proof/seat-roots/s-000001"
WORKTREE_DIR="$XDG_STATE_HOME/telar/proof/roots/workspaces/s-000001"
if [ -e "$SEAT_ROOT" ]; then
  echo "seat root still exists after settle: $SEAT_ROOT" >&2
  exit 1
fi
if [ -e "$WORKTREE_DIR" ]; then
  echo "worktree dir still exists after settle: $WORKTREE_DIR" >&2
  exit 1
fi

REPLAY_OUT="$(cd "$TEAM_DIR" && "$TELAR_BIN" replay)"

printf 'head=%s\n' "$HEAD_SHA"
printf 'mode=%s\n' "$PROOF_MODE"
printf 'case=c-000001 state=%s\n' "$CASE_STATE"
printf 'trail_cost_known=%s trail_cost_turns=%s trail_cost_usd=%s\n' "$COST_KNOWN" "$COST_TURNS" "$COST_USD"
printf 'live_child_group_pgid=%s esrch=confirmed\n' "$CHILD_PGID"
printf 'settle_wait=1s\n'
printf 'worktree=absent\n'
printf 'seat_root=absent\n'
printf 'replay=%s\n' "$REPLAY_OUT"
