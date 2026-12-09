set -u
SECTION=${1:?section}
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
cargo build --locked -q -p telar-cli >/dev/null 2>&1 || { echo "BUILD_FAILED"; exit 1; }
TARGET=$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)
BIN="${CARGO_TARGET_DIR:-$TARGET}/debug/telar"
W=$(mktemp -d "$(cd "${TMPDIR:-/tmp}" && pwd -P)/proof-c1067.XXXXXX")
trap "[ -n \"\${KEEP:-}\" ] || rm -rf \"\$W\"" EXIT
export XDG_CONFIG_HOME="$W/cfg" XDG_DATA_HOME="$W/data" XDG_STATE_HOME="$W/state"
mkdir -p "$W/team"
TRAIL="$W/data/telar/acme/trail.sqlite"
tl() { (cd "$W/team" && env -i PATH=/usr/bin:/bin:/opt/homebrew/bin XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" XDG_STATE_HOME="$XDG_STATE_HOME" "$BIN" "$@"); }

install() {
  IMPORT=$1; ID=$2; AUTO_RIGHT=$3
  cat > "$W/team/installation.ts" <<TS
import { compareString } from "telar/std";
import { answer, contract, defineAction, defineClass, defineInstallation, fields, installation, openChild, protocol, role, set, step, t$IMPORT } from "telar/spec";
import { scenario } from "telar/scenario";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const ID = $ID;
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const echo = defineAction({ id: "acme/action/echo/1", input: contract("echo-in", { id: t.string() }), output: contract("echo-out", { echo: t.string() }), run: ({ id }) => ({ echo: String(id) }) });
const kid = protocol("kid", { states: ["open", "done"], start: "open", final: ["done"], data: fields({ parent: t.string({ nonEmpty: true }) }),
  steps: [step("finish", { from: "open", to: "done", needs: [answer(w, note)] })] });
const pdata = fields({ origin: t.optional(t.string()) });
const parent = protocol("parent", { states: ["open", "spawned", "done"], start: "open", final: ["done"], data: pdata, children: [kid],
  steps: [
    step("spawn", { from: "open", to: "spawned", then: [openChild(kid, { for: w, data: { parent: ID } }), set(pdata.origin, ID), echo({ id: ID })] }),
    step("gate", { from: "spawned", to: "done", needs: [compareString({ left: ID, op: "ne", right: "none" })] }),
  ] });
const manual = protocol("manual", { states: ["open", "handed", "done"], start: "open", final: ["done"], data: pdata, children: [kid],
  steps: [step("hand-off", { from: "open", to: "handed", needs: [answer(w, note)], then: [openChild(kid, { for: w, data: { parent: ID } }), set(pdata.origin, ID)] }), step("close", { from: "handed", to: "done", needs: [answer(w, note)] })] });
export const acme = defineInstallation({ name: "acme", actions: [echo],
  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: parent, protocols: [parent, manual, kid], roster: { seating: {}, caps: {}, grants: {} } }),
  test: (_cfg, spec) => [
    { scenario: scenario({ id: "acme/manual-step-passes-its-case-id", title: "a manual step opens a child carrying its own case id", spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
      .open("\$m", { protocol: manual, data: {} })
      .bindSeat("\$w", { binding: "case", role: w, case: "\$m" })
      .answer({ case: "\$m", seat: "\$w", payload: { text: "go" } }, { expect: { states: { \$m: "handed" }, trail: { scope: "step", contains: [{ kind: "case-opened", data: { parent: "\$m" } }] } } })
      .build() },
    { scenario: scenario({ id: "acme/automatic-step-passes-its-case-id", title: "an automatic step uses its own case id", spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
      .open("\$p", { protocol: parent, data: {} }, { expect: { states: { \$p: "spawned" }, trail: { scope: "step", contains: [{ kind: "case-opened", data: { parent: "\$p" } }] } } })
      .build() },
  ],
});
export const { declare, call } = acme;
TS
}
config() {
  cat > "$W/team/telar.config.ts" <<TS
import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { roles: { worker: { manual: true } } }, initialCases: [{ kind: "open", protocol: "parent", data: {} }] } as never);
TS
}
facts() { sqlite3 "$TRAIL" "$1"; }
host() {
  tl init ./installation.ts >"$W/init.out" 2>&1 || { echo "INIT_REFUSED"; sed -n 1,3p "$W/init.out"; return 1; }
  config
  sed -i.bak 's|initialCases: \[.*\] } as never|initialCases: [{ kind: "open", protocol: "parent", data: {} }, { kind: "open", protocol: "parent", data: {} }] } as never|' "$W/team/telar.config.ts"
  tl host --once >"$W/host.out" 2>&1 || { echo "HOST_FAILED"; sed -n 1,3p "$W/host.out"; return 1; }
}
tally() {
  echo "$1: $(facts "$2")"
}
host_report() {
  host || return
  tally child-data-parent-is-running-case "select sum(json_extract(payload,'\$.data.parent')=json_extract(payload,'\$.origin.parent_case_id'))||'/'||count(*) from facts where kind='case-opened' and json_extract(payload,'\$.protocol')='kid'"
  tally set-origin-is-running-case "select sum(json_extract(payload,'\$.value')=case_id)||'/'||count(*) from facts where kind='case-data-recorded'"
  tally call-action-arg-is-running-case "select sum(json_extract(payload,'\$.args.id')=case_id)||'/'||count(*) from facts where kind='action-requested'"
  tally check-arg-is-running-case "select sum(json_extract(payload,'\$.args.left')=case_id)||'/'||count(*) from facts where kind='check-observed'"
  echo "replay: $(tl replay 2>&1 | grep -oE '^REPLAY_OK acme')"
}
body() {
case "$SECTION" in
  control-host) install '' '"c-000001"' c-000001; host_report ;;
  host) install ', currentCase' 'currentCase.id' c-000001; host_report ;;
  control-test) install '' '"c-000001"' c-000001; tl init ./installation.ts >/dev/null 2>&1; config; tl test 2>&1 | grep -E '^(PASSED|FAILED|TESTED)' | sed -E 's/, [0-9]+ steps, replay ok//' ;;
  test) install ', currentCase' 'currentCase.id' c-000001; tl init ./installation.ts >"$W/init.out" 2>&1 || { echo INIT_REFUSED; sed -n 1,2p "$W/init.out"; return; }; config; tl test 2>&1 | grep -E '^(PASSED|FAILED|TESTED)' | sed -E 's/, [0-9]+ steps, replay ok//' ;;
  reject-other-field)
    install ', currentCase' '({ ...currentCase.id, part: "state" } as never)' c-000001
    if tl init ./installation.ts >"$W/adm.out" 2>&1 && config && tl test >>"$W/adm.out" 2>&1; then echo "admitted"; else echo "refused"; fi
    if grep -qF '$case' "$W/adm.out"; then echo "message names \$case"; else echo "message does not name \$case"; fi ;;
  docs)
    grep -q "currentCase" docs/reference/spec-schema.md && echo "spec-schema documents currentCase" || echo "spec-schema lacks currentCase"
    grep -qE 'ArgValue.*\$case: "id"' docs/reference/spec-wire-types.md && echo 'spec-wire-types ArgValue lists $case' || echo 'spec-wire-types ArgValue lacks $case'
    pnpm --dir packages/telar run docs:check >/dev/null 2>&1 && echo "docs:check ok" || echo "docs:check failed"
    bad=0; for p in .claude/skills/core-formal/mutants/*.patch; do git apply --check "$p" >/dev/null 2>&1 || { bad=1; echo "patch broken: $p"; }; done
    [ "$bad" = 0 ] && echo "mutant patches apply" ;;
  *) echo "unknown section $SECTION"; exit 2 ;;
esac
}
body 2>&1
