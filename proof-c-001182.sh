set -u
SECTION=${1:?section}
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
cargo build --locked -q -p telar-cli >/dev/null 2>&1 || { echo "BUILD_FAILED"; exit 1; }
TARGET=$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)
BIN="${CARGO_TARGET_DIR:-$TARGET}/debug/telar"
W=$(mktemp -d "$(cd "${TMPDIR:-/tmp}" && pwd -P)/proof-c1182.XXXXXX")
trap "[ -n \"\${KEEP:-}\" ] || rm -rf \"\$W\"" EXIT
export XDG_CONFIG_HOME="$W/cfg" XDG_DATA_HOME="$W/data" XDG_STATE_HOME="$W/state"
mkdir -p "$W/team"
TRAIL="$W/data/telar/acme/trail.sqlite"
tl() { (cd "$W/team" && env -i PATH=/usr/bin:/bin:/opt/homebrew/bin XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" XDG_STATE_HOME="$XDG_STATE_HOME" ${SEAT:+TELAR_SEAT=$SEAT} "$BIN" "$@"); }

install() {
  local helper=$1 need=$2 mode=$3 gate
  if [ "$mode" = go ]; then gate="$need, answer(w, goC)"; else gate="$need"; fi
  cat > "$W/team/installation.ts" <<TS
import { answer, childrenEnded, ${helper}contract, defineClass, defineInstallation, defineRunner, installation, openChild, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const stub = defineRunner({ id: "acme/runner/stub/1", options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "working", holder: { runner: "stub", thread: "thread-" + seat.seat } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {} });
const planC = contract("plan-c", t.tagged("Plan", {}));
const goC = contract("go-c", t.tagged("Go", {}));
const endC = contract("end-c", t.union({ Done: {}, Drop: {}, Fail: {} }));
const task = protocol("task", { states: ["open", "done", "dropped", "failed"], start: "open", final: ["done", "dropped", "failed"], data: {},
  steps: [
    step("finish", { from: "open", to: "done", needs: [answer(w, endC, ["Done"])] }),
    step("drop", { from: "open", to: "dropped", needs: [answer(w, endC, ["Drop"])] }),
    step("fail", { from: "open", to: "failed", needs: [answer(w, endC, ["Fail"])] }),
  ] });
const parent = protocol("parent", { states: ["open", "working", "decided", "done"], start: "open", final: ["done"], data: {}, children: [task],
  steps: [
    step("plan", { from: "open", to: "working", needs: [answer(w, planC)], then: [openChild(task, { for: w, data: {} }), openChild(task, { for: w, data: {} })] }),
    step("go", { from: "working", to: "decided", needs: [$gate] }),
    step("end", { from: "decided", to: "done", needs: [childrenEnded({ protocol: task, allowEmpty: false })] }),
  ] });
export const acme = defineInstallation({ name: "acme", runners: [stub],
  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: parent, protocols: [parent, task], messages: [], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = acme;
TS
}
setup() {
  install "$1" "$2" "$3"
  tl init ./installation.ts >"$W/init.out" 2>&1 || { echo "INIT_REFUSED"; sed -n 1,3p "$W/init.out"; return 1; }
  cat > "$W/team/telar.config.ts" <<TS
import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { runner: "acme/runner/stub/1", roles: { worker: { manual: true } } }, initialCases: [{ kind: "open", protocol: "parent", data: {} }] } as never);
TS
}
start() {
  setup "$1" "$2" "$3" || return 1
  tl host --once >"$W/host.out" 2>&1 || { echo "HOST_FAILED"; sed -n 1,3p "$W/host.out"; return 1; }
  say plan '{"_tag":"Plan"}' c-000001 || return 1
  tl host --once >"$W/host2.out" 2>&1
}
say() {
  printf '%s' "$2" > "$W/team/p.json"
  SEAT=acme/s-${3#c-} tl answer "$3" p.json >"$W/answer.$1.out" 2>&1
}
phase() { tl cases --all --json | jq -r --arg c "$1" '.rows[] | select(.case==$c) | .phase'; }
cstate() { tl cases --all --json | jq -r --arg c "$1" '.rows[] | select(.case==$c) | .state'; }
gate_line() { tl case c-000001 | grep -E "(^|[[:space:]])go " | head -1; }
gate_view() {
  local l; l=$(gate_line)
  local met=no pending=no
  case "$l" in *pending*) pending=yes ;; esac
  case "$l" in *" met"*) met=yes ;; esac
  echo "$1 go-need: met=$met pending=$pending"
}
names() {
  local l; l=$(gate_line)
  local d=no p=no
  case "$l" in *done*) d=yes ;; esac
  case "$l" in *dropped*) p=yes ;; esac
  echo "go-line-names: done=$d dropped=$p"
}
wire() {
  sqlite3 "$TRAIL" "select canonical_json from spec_artifacts" | jq -S -c '[.protocols.parent.steps[] | select(.name=="go") | .needs[] | select(.kind=="children")] | .[0] | {condition, state, states}'
}
specid() { tl case c-000001 | awk '$1=="spec"{print $2}'; }
replay_ok() { tl replay 2>&1 | grep -oE '^REPLAY_OK acme'; }
go_answer() { say go '{"_tag":"Go"}' c-000001 && echo accepted || echo refused; }
Done='{"_tag":"Done"}'
Drop='{"_tag":"Drop"}'
Fail='{"_tag":"Fail"}'

SINGLE='childrenEndedIn(task, "done", { allowEmpty: false })'
MULTI='childrenEndedIn(task, ["done", "dropped"], { allowEmpty: false })'
ANY='anyChildEndedIn(task, "done", { allowEmpty: false })'
ANYM='anyChildEndedIn(task, ["done", "dropped"], { allowEmpty: false })'

body() {
case "$SECTION" in
  single-met)
    start childrenEndedIn, "$SINGLE" go || return
    echo "wire: $(wire)"
    echo "spec-id: $(specid)"
    gate_view none-ended; names
    say a "$Done" c-000002; gate_view one-done
    say b "$Done" c-000003; gate_view both-done
    echo "go: $(go_answer)"
    echo "parent: $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  single-dropped)
    start childrenEndedIn, "$SINGLE" go || return
    say a "$Done" c-000002; say b "$Drop" c-000003
    gate_view done-and-dropped
    echo "go: $(go_answer)"
    echo "parent: $(cstate c-000001) $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  multi-met)
    start childrenEndedIn, "$MULTI" go || return
    echo "wire: $(wire)"
    gate_view none-ended; names
    say a "$Done" c-000002; gate_view one-done
    say b "$Drop" c-000003; gate_view done-and-dropped
    echo "go: $(go_answer)"
    echo "parent: $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  multi-blocked)
    start childrenEndedIn, "$MULTI" go || return
    say a "$Done" c-000002; say b "$Fail" c-000003
    gate_view done-and-failed
    echo "go: $(go_answer)"
    echo "parent: $(cstate c-000001) $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  any-gate)
    start anyChildEndedIn, "$ANY" go || return
    echo "wire: $(wire | jq -c '{condition, states: (.states // [.state])}')"
    gate_view none-ended; names
    say a "$Drop" c-000002; gate_view dropped-only
    echo "go-while-pending: $(go_answer)"
    say b "$Done" c-000003; gate_view one-done-one-dropped
    echo "go: $(go_answer)"
    echo "parent: $(cstate c-000001) $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  any-sibling-open)
    start anyChildEndedIn, "$ANY" go || return
    say a "$Done" c-000002
    echo "sibling-c-000003: $(phase c-000003)"
    gate_view one-done-sibling-open
    echo "go: $(go_answer)"
    echo "parent: $(cstate c-000001) $(phase c-000001)"
    say b "$Drop" c-000003
    echo "after-sibling-ends: $(cstate c-000001) $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  any-auto)
    start anyChildEndedIn, "$ANYM" auto || return
    echo "wire: $(wire | jq -c '{condition, states: (.states // [.state])}')"
    echo "before: $(cstate c-000001)"
    say a "$Fail" c-000002; echo "one-failed: $(cstate c-000001)"
    say b "$Drop" c-000003
    echo "one-dropped-sibling-failed: $(cstate c-000001) $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  any-auto-open)
    start anyChildEndedIn, "$ANYM" auto || return
    say a "$Drop" c-000002
    echo "sibling-c-000003: $(phase c-000003)"
    echo "same-batch-state: $(cstate c-000001) $(phase c-000001)"
    echo "replay: $(replay_ok)" ;;
  refusals)
    t() {
      local label=$1 helper=$2 need=$3
      rm -rf "$W/team" "$W/data" "$W/cfg" "$W/state"; mkdir -p "$W/team"
      if setup "$helper" "$need" go >"$W/r.out" 2>&1 && tl check >>"$W/r.out" 2>&1; then echo "$label: admitted"; else echo "$label: refused"; fi
    }
    t control-single childrenEndedIn, "$SINGLE"
    t control-valid-any anyChildEndedIn, "$ANY"
    t control-valid-multi childrenEndedIn, "$MULTI"
    t any-allow-empty anyChildEndedIn, 'anyChildEndedIn(task, "done", { allowEmpty: true })'
    t any-non-final-state anyChildEndedIn, 'anyChildEndedIn(task, "open" as never, { allowEmpty: false })'
    t any-unknown-state anyChildEndedIn, 'anyChildEndedIn(task, "nowhere" as never, { allowEmpty: false })'
    t any-empty-list anyChildEndedIn, 'anyChildEndedIn(task, [] as never, { allowEmpty: false })'
    t any-duplicate anyChildEndedIn, 'anyChildEndedIn(task, ["done", "done"] as never, { allowEmpty: false })'
    t ended-in-non-final-in-list childrenEndedIn, 'childrenEndedIn(task, ["done", "open"] as never, { allowEmpty: false })'
    t ended-in-unknown-in-list childrenEndedIn, 'childrenEndedIn(task, ["done", "nowhere"] as never, { allowEmpty: false })'
    t ended-in-empty-list childrenEndedIn, 'childrenEndedIn(task, [] as never, { allowEmpty: false })'
    t ended-in-duplicate childrenEndedIn, 'childrenEndedIn(task, ["done", "done"] as never, { allowEmpty: false })' ;;
  types)
    cd packages/telar || return
    pnpm install --frozen-lockfile >"$W/pnpm.out" 2>&1 || { echo "PNPM_FAILED"; return; }
    cat > tests/proof-c-001182-types.ts <<'TS'
import { anyChildEndedIn, childrenEndedIn, protocol, step, role, answer, contract, t } from "../src/spec.js";
const w = role("worker", { view: "all" });
const c = contract("c", t.tagged("C", {}));
const task = protocol("task", { states: ["open", "done", "dropped"], start: "open", final: ["done", "dropped"], data: {}, steps: [step("s", { from: "open", to: "done", needs: [answer(w, c)] })] });
export const ok = [
  childrenEndedIn(task, "done", { allowEmpty: false }),
  childrenEndedIn(task, ["done", "dropped"], { allowEmpty: false }),
  anyChildEndedIn(task, "done", { allowEmpty: false }),
  anyChildEndedIn(task, ["done", "dropped"], { allowEmpty: false }),
];
// @ts-expect-error open is not a final state
childrenEndedIn(task, ["done", "open"], { allowEmpty: false });
// @ts-expect-error open is not a final state
anyChildEndedIn(task, "open", { allowEmpty: false });
// @ts-expect-error open is not a final state
anyChildEndedIn(task, ["open", "done"], { allowEmpty: false });
// @ts-expect-error nowhere is not a state
anyChildEndedIn(task, ["nowhere"], { allowEmpty: false });
TS
    if pnpm exec tsrs --noEmit -p tsconfig.json >"$W/tsrs.out" 2>&1; then echo "types: ok"; else echo "types: errors"; sed -n 1,5p "$W/tsrs.out"; fi
    rm -f tests/proof-c-001182-types.ts ;;
  docs)
    n=$(grep -c '^### `anyChildEndedIn`' docs/reference/spec-core.md); echo "docs-anyChildEndedIn-heading: $n"
    n=$(grep -c '^### `childrenEndedIn`' docs/reference/spec-core.md); echo "docs-childrenEndedIn-heading: $n"
    echo "docs-names-any-ended-in-wire: $(grep -c 'any-ended-in' docs/reference/spec-wire-types.md | sed 's/^[1-9][0-9]*$/yes/;s/^0$/no/')"
    echo "docs-names-states-wire: $(grep 'kind: "children"' docs/reference/spec-wire-types.md | grep -q 'states' && echo yes || echo no)"
    echo "docs-check: $( (cd packages/telar && pnpm install --frozen-lockfile >/dev/null 2>&1 && pnpm run -s docs:check >/dev/null 2>&1) && echo ok || echo fail)" ;;
  check)
    if just check >"$W/just.out" 2>&1; then echo "just-check: ok"; else echo "just-check: failed"; tail -5 "$W/just.out"; fi ;;
  patches)
    bad=0; for p in .claude/skills/core-formal/mutants/*.patch; do git apply --check "$p" >/dev/null 2>&1 || { bad=1; echo "patch broken: $p"; }; done
    [ "$bad" = 0 ] && echo "mutant patches apply" ;;
  *) echo "unknown section $SECTION"; exit 2 ;;
esac
}
body 2>&1
[ -n "${DBG:-}" ] && { echo "--- case"; tl case c-000001; echo "--- answers"; head -c 600 "$W"/answer.*.out; echo "--- cases"; tl cases --all --json | head -c 800; }
