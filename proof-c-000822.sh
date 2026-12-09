set -u
SECTION=${1:?section}
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
cargo build --locked -q -p telar-cli >/dev/null 2>&1 || { echo "BUILD_FAILED"; exit 1; }
TARGET=$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)
BIN="${CARGO_TARGET_DIR:-$TARGET}/debug/telar"
W=$(mktemp -d "$(cd "${TMPDIR:-/tmp}" && pwd -P)/proof-c822.XXXXXX")
trap "[ -n \"\${KEEP:-}\" ] || rm -rf \"\$W\"" EXIT
export XDG_CONFIG_HOME="$W/cfg" XDG_DATA_HOME="$W/data" XDG_STATE_HOME="$W/state"
mkdir -p "$W/team"
TRAIL="$W/data/telar/acme/trail.sqlite"
tl() { (cd "$W/team" && env -i PATH=/usr/bin:/bin:/opt/homebrew/bin XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" XDG_STATE_HOME="$XDG_STATE_HOME" "$BIN" "$@"); }

install() {
  READ=$1
  cat > "$W/team/installation.ts" <<TS
import { scenario } from "telar/scenario";
import { contract, defineAction, defineClass, defineInstallation, defineQuery, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const row: StandardSchema<unknown> = { "~standard": { version: 1, vendor: "acme", validate: (value) => ({ value }) } };
const ids = defineQuery({ name: "ids", sql: "SELECT id FROM cases ORDER BY id", row });
const requested = defineQuery({ name: "requested", sql: "SELECT count(*) AS n FROM facts WHERE kind = 'action-requested'", row });
const out = contract("peek-out", { ids: t.string(), requested: t.string() });
const peek = defineAction({ id: "acme/action/peek/1", input: contract("peek-in", {}), output: out,
  run: (_i, powers) => ({ ids: JSON.stringify(powers.read.query(ids, {})), requested: JSON.stringify(powers.read.query(requested, {})) }) });
const probe = defineAction({ id: "acme/action/probe/1", input: contract("probe-in", { db: t.string() }), output: contract("probe-out", { state: t.string() }),
  run: ({ db }, powers) => ({ state: powers.process({ executable: "/usr/bin/sqlite3", args: [db, "BEGIN IMMEDIATE; COMMIT;"] }).exitCode === 0 ? "unlocked" : "locked" }) });
const once = (name: string, then: unknown) => protocol(name, { data: fields({}), states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("run", { from: "open", to: "done", then: [then as never] })] });
const peeks = once("peeks", peek({}));
const probes = once("probes", probe({ db: "$TRAIL" }));
export const acme = defineInstallation({ name: "acme", actions: [peek, probe], capabilities: ["process", "read"],
  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: peeks, protocols: [peeks, probes],
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "/usr/bin/sqlite3", argsPrefix: [] }]$READ } } } }),
  test: (_cfg, spec) => [
    { scenario: scenario({ id: "acme/unstubbed-action-reads", title: "an unstubbed action reads its case view", spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
      .open("\$t", { protocol: peeks, data: {} }, { expect: { states: { \$t: "done" }, trail: { scope: "step", contains: [{ kind: "action-completed", case: "\$t", ok: $SCEN_OK, $SCEN_BODY }] } } })
      .build() },
    { scenario: scenario({ id: "acme/stubbed-action-keeps-stub", title: "a stubbed action keeps its stub", spec, world: { clockStart: "2026-01-01T00:00:00Z", actions: { "acme/action/peek/1": { returns: { ids: "stub", requested: "stub" } } } } })
      .open("\$t", { protocol: peeks, data: {} }, { expect: { states: { \$t: "done" }, trail: { scope: "step", contains: [{ kind: "action-completed", case: "\$t", output: { ids: "stub" } }] } } })
      .build() },
  ],
});
export const { declare, call } = acme;
TS
}
config() {
  cat > "$W/team/telar.config.ts" <<TS
import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { roles: { worker: { manual: true } } }, initialCases: $1 } as never);
TS
}
done_out() { sqlite3 "$TRAIL" "select coalesce(json_extract(payload,'\$.ok'),'')||' '||coalesce(json_extract(payload,'\$.code'),'')||' '||coalesce(json_extract(payload,'\$.output.ids'),'')||' '||coalesce(json_extract(payload,'\$.output.requested'),'')||coalesce(json_extract(payload,'\$.output.state'),'') from facts where kind='action-completed' order by seq"; }

body() {
case "$SECTION" in
  host-view|host-replay)
    SCEN_OK=true; SCEN_BODY='output: {}'; install ', read: true'
    tl init ./installation.ts >/dev/null 2>&1
    config '[{ kind: "open", protocol: "peeks", data: {} }, { kind: "open", protocol: "peeks", data: {} }]'
    tl host --once >"$W/host.out" 2>&1; [ -n "${DEBUG:-}" ] && cat "$W/host.out"
    if [ "$SECTION" = host-view ]; then done_out; else tl replay | grep -oE '^REPLAY_OK acme'; fi ;;
  host-lock)
    SCEN_OK=true; SCEN_BODY='output: {}'; install ', read: true'
    tl init ./installation.ts >/dev/null 2>&1
    config '[{ kind: "open", protocol: "probes", data: {} }]'
    tl host --once >"$W/host.out" 2>&1; [ -n "${DEBUG:-}" ] && cat "$W/host.out"
    done_out ;;
  host-ungranted)
    SCEN_OK=true; SCEN_BODY='output: {}'; install ''
    tl init ./installation.ts >/dev/null 2>&1
    config '[{ kind: "open", protocol: "peeks", data: {} }]'
    tl host --once >"$W/host.out" 2>&1; [ -n "${DEBUG:-}" ] && cat "$W/host.out"
    done_out ;;
  test-granted|explore)
    SCEN_OK=true; SCEN_BODY='output: { ids: "[{\"id\":\"c-000001\"}]", requested: "[{\"n\":1}]" }'; install ', read: true'
    tl init ./installation.ts >/dev/null 2>&1
    if [ "$SECTION" = test-granted ]; then
      tl test 2>&1 | grep -oE '^(PASSED|FAILED) test [0-9]+ \([^,]*|^TESTED acme \([0-9]+ scenarios'
    else
      tl explore --depth 1 >"$W/explore.out" 2>&1; echo "exit=$?"
    fi ;;
  test-ungranted)
    SCEN_OK=false; SCEN_BODY='code: "GRANT_REFUSED"'; install ''
    tl init ./installation.ts >/dev/null 2>&1
    tl test 2>&1 | grep -oE '^(PASSED|FAILED) test [0-9]+ \([^,]*|^TESTED acme \([0-9]+ scenarios' ;;
esac
}
body 2>&1
