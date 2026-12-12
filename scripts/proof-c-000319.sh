#!/bin/bash
set -u
SCEN="${1:-}"
cargo build --locked -q -p telar-cli || { echo BUILD_FAILED; exit 1; }
BIN="$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)/debug/telar"
D=$(mktemp -d "${TMPDIR:-/tmp}/telar-c319.XXXXXX")
HOSTPIDS=""
cleanup() {
  for p in $HOSTPIDS; do kill -9 "$p" 2>/dev/null; done
  for f in "$D"/*.pid "$D"/*.child; do [ -e "$f" ] && kill -9 "$(cat "$f")" 2>/dev/null; done
  pkill -9 -f "$D" 2>/dev/null
  rm -rf "$D"
}
trap cleanup EXIT
mkdir -p "$D/cfg" "$D/xc" "$D/xd" "$D/xs"
export XDG_CONFIG_HOME="$D/xc" XDG_DATA_HOME="$D/xd" XDG_STATE_HOME="$D/xs" TELAR_BIN="$BIN"
ST="$D/xs/telar/acme"
TRAIL="$D/xd/telar/acme/trail.sqlite"
PASSES="$ST/host-passes.sqlite"

cat > "$D/cfg/agent.py" <<'PY'
#!/usr/bin/env python3
import json, os, sys, subprocess, time
cfg = json.load(open(sys.argv[1]))
with open(cfg["launches"], "a") as f:
    f.write("x\n")
with open(cfg["pidFile"], "w") as f:
    f.write(str(os.getpid()))
child = subprocess.Popen(["sleep", "600"])
with open(cfg["childFile"], "w") as f:
    f.write(str(child.pid))
def send(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if "method" not in msg:
        continue
    m, mid = msg["method"], msg.get("id")
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}, "agentInfo": {"name": "proof", "version": "1"}}})
    elif m in ("session/new", "session/load"):
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": cfg["session"]}})
    elif m == "session/prompt":
        open(cfg["promptFile"], "w").close()
        env = {**os.environ, **cfg["env"]}
        if cfg.get("fifo"):
            open(cfg["fifo"]).read()
        if cfg.get("delay"):
            time.sleep(cfg["delay"])
        if cfg.get("ask"):
            subprocess.run([os.environ["TELAR_BIN"], "ask", cfg["ask"]], check=True, env=env, capture_output=True)
            for raw in sys.stdin:
                raw = raw.strip()
                if raw and json.loads(raw).get("method") == "session/cancel":
                    break
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
            continue
        if cfg.get("never"):
            time.sleep(100000)
        subprocess.run([os.environ["TELAR_BIN"], "answer", cfg["case"], cfg["answerFile"]], check=True, env=env, capture_output=True)
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
PY
chmod +x "$D/cfg/agent.py"
echo '{}' > "$D/ans.json"

cat > "$D/cfg/installation.ts" <<'TS'
import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
import { acpRuntime } from "telar/std";
const slow = role("slow", { view: "all" });
const fast = role("fast", { view: "all" });
const ops = defineClass("ops", { authorized: [slow, fast] });
const empty = contract("empty", {});
const data = fields({ title: t.string({ nonEmpty: true }) });
const slowp = protocol("slowp", { data, states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(slow, empty)] })] });
const fastp = protocol("fastp", { data, states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(fast, empty)] })] });
export const acme = defineInstallation({ name: "acme", runtimes: [acpRuntime], spec: () => installation({ name: "acme", roles: [slow, fast], classes: [ops], protocols: [slowp, fastp], root: slowp, roster: { seating: {}, caps: {}, bindings: { slow: { by: "case" }, fast: { by: "case" } } } }) });
export const { declare, call } = acme;
TS

agent_cfg() {
  local role="$1" case_id="$2" extra="$3"
  python3 - "$D" "$role" "$case_id" "$extra" <<'PY'
import json, sys
D, role, case_id, extra = sys.argv[1:5]
c = {"launches": f"{D}/{role}.launches", "pidFile": f"{D}/{role}.pid", "childFile": f"{D}/{role}.child", "promptFile": f"{D}/{role}.prompt", "session": f"sess-{role}", "case": case_id, "answerFile": f"{D}/ans.json", "env": {"XDG_CONFIG_HOME": f"{D}/xc", "XDG_DATA_HOME": f"{D}/xd", "XDG_STATE_HOME": f"{D}/xs"}}
c.update(json.loads(extra))
json.dump(c, open(f"{D}/{role}.cfg.json", "w"))
PY
}

setup() {
  local wake="$1" slow_tms="$2" slow_extra="$3" fast_extra="$4" poll="${5:-1000}"
  mkfifo "$D/slow.fifo" 2>/dev/null
  agent_cfg slow c-000001 "$slow_extra"
  agent_cfg fast c-000002 "$fast_extra"
  ( cd "$D/cfg" && "$BIN" init ./installation.ts >/dev/null 2>&1 ) || { echo INIT_FAILED; exit 1; }
  local tms=""
  [ -n "$slow_tms" ] && tms=", timeoutMs: $slow_tms"
  local seating="seating: { roles"
  [ -n "$wake" ] && seating="seating: { wakeTimeoutMs: $wake, roles"
  cat > "$D/cfg/telar.config.ts" <<TS
import { acme } from "./installation.ts";
export default acme.config({ name: "acme", pollIntervalMs: $poll, initialCases: [{ kind: "open", protocol: "slowp", data: { title: "slow" } }, { kind: "open", protocol: "fastp", data: { title: "fast" } }], $seating: { slow: { mode: "turn", profile: { runtime: "telar.std/runtime/acp/1", account: "acct-slow", cfg: { executable: "$D/cfg/agent.py", args: ["$D/slow.cfg.json"]$tms } } }, fast: { mode: "turn", profile: { runtime: "telar.std/runtime/acp/1", account: "acct-fast", cfg: { executable: "$D/cfg/agent.py", args: ["$D/fast.cfg.json"] } } } } } } as never);
TS
}

start_host() {
  ( cd "$D/cfg" && exec "$BIN" host >> "$D/host.log" 2>&1 ) &
  HOSTPIDS="$HOSTPIDS $!"
  LASTHOST=$!
}

waitfor() {
  local secs="$1"; shift
  local n=$((secs * 5)) i
  for i in $(seq 1 "$n"); do
    "$@" && return 0
    sleep 0.2
  done
  return 1
}

yn() { if "$@"; then echo yes; else echo no; fi; }
q() { sqlite3 -readonly "$TRAIL" "$1" 2>/dev/null; }
passes() { sqlite3 -readonly "$PASSES" "select count(*) from host_passes" 2>/dev/null || echo 0; }
has_prompt() { [ -e "$D/$1.prompt" ]; }
work_seq() { q "select min(seq) from facts where kind='work-recorded' and payload like '%\"cases\":[\"$1\"]%' $2"; }
case_closed() { [ "$(q "select count(*) from facts where kind='case-closed' and case_id='$1'")" -ge 1 ] 2>/dev/null; }
work_recorded() { [ -n "$(work_seq "$1" "")" ]; }
outcome_of() { q "select json_extract(payload,'\$.outcome') from facts where kind='work-recorded' and payload like '%\"cases\":[\"$1\"]%' order by seq limit 1"; }
alive() { [ -s "$1" ] && kill -0 "$(cat "$1")" 2>/dev/null; }
adapters_left() {
  local n=0 f
  for f in "$D"/*.pid "$D"/*.child; do [ -e "$f" ] && alive "$f" && n=$((n + 1)); done
  echo "$n"
}
no_adapters() { [ "$(adapters_left)" = 0 ]; }
launches() { if [ -e "$D/$1.launches" ]; then wc -l < "$D/$1.launches" | tr -d ' '; else echo 0; fi; }
seat_state() { cat "$ST/seats/$1.json" 2>/dev/null; }
release_slow() { timeout 10 bash -c ": > '$D/slow.fifo'"; }
stop_host() { for p in $HOSTPIDS; do kill "$p" 2>/dev/null; done; HOSTPIDS=""; sleep 1; }

check_cfg() { ( cd "$D/cfg" && "$BIN" check >/dev/null 2>&1 ) && echo ok || echo refused; }
require_check() { local c; c=$(check_cfg); echo "check=$c"; [ "$c" = ok ] || exit 1; }

wait_overlap() {
  has_prompt slow || return 1
  case_closed c-000002
}

long_turn() {
  setup 1000 60000 '{"fifo": "'"$D"'/slow.fifo"}' '{}'
  require_check
  start_host
  echo "a-in-flight=$(yn waitfor 25 has_prompt slow)"
  waitfor 25 case_closed c-000002
  if [ -z "$(work_seq c-000001 '')" ] && has_prompt slow; then echo "b-served-while-a-in-flight=yes"; else echo "b-served-while-a-in-flight=no"; fi
  local p0 p1
  p0=$(passes)
  waitfor 25 bash -c "[ \"\$(sqlite3 -readonly '$PASSES' 'select count(*) from host_passes' 2>/dev/null || echo 0)\" -ge $((p0 + 2)) ]"
  p1=$(passes)
  if [ -z "$(work_seq c-000001 '')" ] && [ "$p1" -ge $((p0 + 2)) ]; then echo "host-passes-while-a-in-flight>=2=yes"; else echo "host-passes-while-a-in-flight>=2=no"; fi
  echo "a-launches=$(launches slow)"
  local st pg
  st=$(seat_state s-000001)
  pg=$(echo "$st" | jq -r '.activePgid // empty')
  echo "a-activePgid-recorded=$([ -n "$pg" ] && echo yes || echo no) launchUnresolved=$(echo "$st" | jq -r '.launchUnresolved // false')"
  echo "a-group-alive=$([ -n "$pg" ] && kill -0 -- "-$pg" 2>/dev/null && echo yes || echo no)"
  release_slow
  echo "a-completed=$(yn waitfor 25 case_closed c-000001)"
  waitfor 25 work_recorded c-000001
  echo "a-outcome=$(outcome_of c-000001) session=$(q "select json_extract(payload,'\$.session') from facts where kind='work-recorded' and payload like '%\"cases\":[\"c-000001\"]%' order by seq limit 1")"
  local bs as
  bs=$(work_seq c-000002 ""); as=$(work_seq c-000001 "")
  if [ -n "$bs" ] && [ -n "$as" ] && [ "$bs" -lt "$as" ]; then echo "b-recorded-before-a=yes"; else echo "b-recorded-before-a=no"; fi
  echo "a-launches-after=$(launches slow)"
  waitfor 15 no_adapters
  echo "adapters-left=$(adapters_left)"
  stop_host
  ( cd "$D/cfg" && "$BIN" replay 2>&1 | sed -E 's/^(REPLAY_OK).*/\1/' | head -1 | sed 's/^REPLAY_OK$/replay=ok/' )
}

deadline_one() {
  local label="$1" wake="$2" tms="$3"
  setup "$wake" "$tms" '{"never": true}' '{}'
  local chk
  chk=$(check_cfg)
  if [ "$chk" != ok ]; then echo "$label check=refused"; return; fi
  start_host
  echo "$label a-in-flight=$(yn waitfor 25 has_prompt slow)"
  echo "$label a-ended-by-deadline=$(yn waitfor 25 work_recorded c-000001)"
  echo "$label a-outcome=$(outcome_of c-000001)"
  waitfor 15 no_adapters
  echo "$label adapters-left=$(adapters_left)"
  stop_host
}

range_one() {
  setup "" "$1" '{}' '{}'
  echo "timeoutMs=$1 check=$(check_cfg)"
}

once() {
  setup 1000 60000 '{"delay": 3}' '{}'
  require_check
  ( cd "$D/cfg" && "$BIN" host --once >/dev/null 2>&1 ); echo "once-exit=$?"
  echo "a-case-closed=$(yn case_closed c-000001)"
  echo "a-outcome=$(outcome_of c-000001)"
  echo "b-outcome=$(outcome_of c-000002)"
  echo "adapters-left=$(adapters_left)"
  ( cd "$D/cfg" && "$BIN" replay 2>&1 | sed -E 's/^(REPLAY_OK).*/\1/' | head -1 | sed 's/^REPLAY_OK$/replay=ok/' )
}

ask() {
  setup 1000 60000 '{"ask": "which branch?", "delay": 3}' '{}'
  require_check
  start_host
  echo "a-in-flight=$(yn waitfor 25 has_prompt slow)"
  echo "b-served=$(yn waitfor 25 case_closed c-000002)"
  echo "a-ended=$(yn waitfor 25 work_recorded c-000001)"
  echo "a-outcome=$(outcome_of c-000001)"
  waitfor 15 no_adapters
  echo "adapters-left=$(adapters_left)"
  stop_host
}

restart() {
  setup 1000 60000 '{"fifo": "'"$D"'/slow.fifo"}' '{}'
  require_check
  start_host
  local h1="$LASTHOST"
  echo "a-in-flight=$(yn waitfor 25 has_prompt slow)"
  waitfor 25 case_closed c-000002
  if [ -z "$(work_seq c-000001 '')" ] && has_prompt slow; then echo "b-served-while-a-in-flight=yes"; else echo "b-served-while-a-in-flight=no"; fi
  local pg
  pg=$(seat_state s-000001 | jq -r '.activePgid // empty')
  echo "a-activePgid-recorded=$([ -n "$pg" ] && echo yes || echo no)"
  { kill -9 "$h1"; wait "$h1"; } 2>/dev/null; HOSTPIDS=""
  sleep 1
  echo "a-group-alive-after-host-kill=$([ -n "$pg" ] && kill -0 -- "-$pg" 2>/dev/null && echo yes || echo no)"
  start_host
  local p0
  p0=$(passes)
  waitfor 25 bash -c "[ \"\$(sqlite3 -readonly '$PASSES' 'select count(*) from host_passes' 2>/dev/null || echo 0)\" -ge $((p0 + 2)) ]"
  echo "a-launches=$(launches slow)"
  echo "a-group-alive-after-restart=$([ -n "$pg" ] && kill -0 -- "-$pg" 2>/dev/null && echo yes || echo no)"
  echo "a-activePgid-kept=$(seat_state s-000001 | jq -r 'if .activePgid then "yes" else "no" end')"
  local stuck
  stuck=$( ( cd "$D/cfg" && "$BIN" status --json 2>/dev/null ) | jq -r '[.instances[0].stuck[]? , .stuck[]?] | map(.case // .id // .) | map(tostring) | join(",")' 2>/dev/null)
  echo "stuck-cases=${stuck:-none}"
  echo "a-recorded=$(yn work_recorded c-000001)"
  stop_host
  [ -n "$pg" ] && kill -9 -- "-$pg" 2>/dev/null
}

case "$SCEN" in
  long-turn) long_turn ;;
  deadline)
    bash "$0" deadline-one timeoutMs=2000-over-wake=60000 60000 2000
    bash "$0" deadline-one no-timeoutMs-wake=2000 2000 ""
    ;;
  deadline-one) deadline_one "$2" "$3" "$4" ;;
  range)
    for v in 1000 86400000 999 86400001 1500.5 '"5000"' 0 -1; do bash "$0" range-one "$v"; done
    ;;
  range-one) range_one "$2" ;;
  once) once ;;
  ask) ask ;;
  restart) restart ;;
  *) echo "usage: $0 long-turn|deadline|range|once|ask|restart"; exit 2 ;;
esac
