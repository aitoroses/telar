#!/bin/bash
set -u
cargo build --locked -q -p telar-cli || { echo BUILD_FAILED; exit 1; }
j() (
set -u
TMS="$1"; SLEEP="$2"; LO="$3"; HI="$4"
BIN="$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)/debug/telar"
D=$(mktemp -d "${TMPDIR:-/tmp}/telar-timeout.XXXXXX")
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/cfg" "$D/xdg-config" "$D/xdg-data" "$D/xdg-state"
printf '#!/bin/sh\n: > "$(dirname "$0")/spawned"\nexec sleep %s\n' "$SLEEP" > "$D/cfg/cmd.sh"
chmod +x "$D/cfg/cmd.sh"
if [ "$TMS" = omit ]; then REQ="{ executable: \"$D/cfg/cmd.sh\", args: [] }"; else REQ="{ executable: \"$D/cfg/cmd.sh\", args: [], timeoutMs: $TMS }"; fi
cat > "$D/cfg/installation.ts" <<TS
import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const pr = contract("pr", { repo: t.string({ nonEmpty: true }) });
const params: StandardSchema<{ readonly executable: string }> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => ({ value: { executable: String(Reflect.get(Object(raw), "executable")) } }) } };
const probe = defineObserver({ id: "acme/observe/probe/1", params, observe: (_ctx, powers) => {
  try {
    const r = powers.process($REQ);
    return { ok: null, unobservable: "returned exit=" + r.exitCode };
  } catch (e) {
    return { ok: null, unobservable: "threw " + String(Reflect.get(Object(e), "code")) };
  }
} });
const probed = check("probe.ok", { input: pr, observe: { observer: "acme/observe/probe/1", params: { executable: "$D/cfg/cmd.sh" } } });
const data = fields({ repo: t.string({ nonEmpty: true }) });
const work = protocol("work", { data, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("go", { from: "open", to: "done", needs: [probed({ repo: data.repo })] })] });
export const acme = defineInstallation({ name: "acme", observers: [probe], capabilities: ["process"],
  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "$D/cfg/cmd.sh", args: [] }] } } } }) });
export const { declare, call } = acme;
TS
cd "$D/cfg"
export XDG_CONFIG_HOME="$D/xdg-config" XDG_DATA_HOME="$D/xdg-data" XDG_STATE_HOME="$D/xdg-state"
"$BIN" init ./installation.ts >/dev/null 2>&1 || { echo "INIT_FAILED"; exit 1; }
cat > telar.config.ts <<'TS'
import { acme } from "./installation.ts";
export default acme.config({ name: "tmo", seating: { roles: { worker: { manual: true } } }, initialCases: [{ kind: "open", protocol: "work", data: { repo: "api" } }] } as never);
TS
CK=$("$BIN" check 2>&1) || { echo "CHECK_FAILED: $CK" | head -c 400; exit 1; }
S=$(date +%s)
"$BIN" host --once >/dev/null 2>&1
E=$(date +%s)
N=$((E-S))
echo "outcome=$("$BIN" status --json 2>&1 | jq -r '.instances[0].unobservable[0].why // "none"')"
if [ "$N" -ge "$LO" ] && [ "$N" -le "$HI" ]; then echo "elapsed=in-window"; else echo "elapsed=outside-window(${N}s not in ${LO}..${HI})"; fi
[ -e "$D/cfg/spawned" ] && echo spawned=yes || echo spawned=no
)
echo "== omit-30s-default"; j omit 30 8 14 2>&1 | awk '/^outcome=returned/{print "outcome=returned";next} /^outcome=threw RUNNER_ERROR/{print "outcome=refused";next} /^outcome=/{print "outcome=failed";next}1'
echo "== 2000-vs-10s"; j 2000 10 1 4 2>&1 | awk '/^outcome=returned/{print "outcome=returned";next} /^outcome=threw RUNNER_ERROR/{print "outcome=refused";next} /^outcome=/{print "outcome=failed";next}1'
echo "== 60000-vs-30s-clamped"; j 60000 30 8 14 2>&1 | awk '/^outcome=returned/{print "outcome=returned";next} /^outcome=threw RUNNER_ERROR/{print "outcome=refused";next} /^outcome=/{print "outcome=failed";next}1'
echo "== 0-refused"; j 0 10 0 2 2>&1 | awk '/^outcome=returned/{print "outcome=returned";next} /^outcome=threw RUNNER_ERROR/{print "outcome=refused";next} /^outcome=/{print "outcome=failed";next}1'
echo "== 5000-vs-1s-completes"; j 5000 1 0 4 2>&1 | awk '/^outcome=returned/{print "outcome=returned";next} /^outcome=threw RUNNER_ERROR/{print "outcome=refused";next} /^outcome=/{print "outcome=failed";next}1'
