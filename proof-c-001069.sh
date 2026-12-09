set -u
SECTION=${1:?section}
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
cargo build --locked -q -p telar-cli >/dev/null 2>&1 || { echo "BUILD_FAILED"; exit 1; }
TARGET=$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)
BIN="${CARGO_TARGET_DIR:-$TARGET}/debug/telar"
W=$(mktemp -d "$(cd "${TMPDIR:-/tmp}" && pwd -P)/proof-c1069.XXXXXX")
trap "[ -n \"\${KEEP:-}\" ] || rm -rf \"\$W\"" EXIT
export XDG_CONFIG_HOME="$W/cfg" XDG_DATA_HOME="$W/data" XDG_STATE_HOME="$W/state"
mkdir -p "$W/team"
TRAIL="$W/data/telar/acme/trail.sqlite"
tl() { (cd "$W/team" && env -i PATH=/usr/bin:/bin:/opt/homebrew/bin XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" XDG_STATE_HOME="$XDG_STATE_HOME" ${SEAT:+TELAR_SEAT=$SEAT} "$BIN" "$@"); }

install() {
  cat > "$W/team/installation.ts" <<'TS'
import { ack, answer, contract, defineClass, defineInstallation, defineRunner, guide, installation, message, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const l = role("lead", { view: "all" });
const b = role("bot", { view: "all" });
const ops = defineClass("ops", { authorized: [w, l, b] });
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const ask = message("ask", { payload: contract("ask-p", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Ask: ${p.text}`, ack: ack.none() });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const stub = defineRunner({ id: "acme/runner/stub/1", options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "working", holder: { runner: "stub", thread: "thread-" + seat.seat } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {} });
const talk = protocol("talk", { states: ["open", "done", "reviewed"], start: "open", final: ["done", "reviewed"], data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(w, note)] }), step("review", { from: "open", to: "reviewed", optional: true, needs: [answer(l, note)] })] });
const chat = protocol("chat", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("end", { from: "open", to: "done", optional: true, needs: [answer(w, note)] })] });
const job = protocol("job", { states: ["open", "build", "done"], start: "open", final: ["done"], data: {},
  steps: [step("start", { from: "open", to: "build", needs: [answer(w, note)] }), step("build", { from: "build", to: "done", needs: [answer(b, note)] })] });
const stand = protocol("stand", { states: ["open", "done"], start: "open", final: ["done"], standing: ["open"], data: {},
  steps: [step("close", { from: "open", to: "done", needs: [answer(b, note)] })] });
export const acme = defineInstallation({ name: "acme", runners: [stub],
  spec: ({ name }) => installation({ name, roles: [w, l, b], classes: [ops], root: talk, protocols: [talk, chat, job, stand], messages: [ask], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = acme;
TS
}
start() {
  CASES=$1
  install
  tl init ./installation.ts >"$W/init.out" 2>&1 || { echo "INIT_REFUSED"; sed -n 1,3p "$W/init.out"; return 1; }
  cat > "$W/team/telar.config.ts" <<TS
import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { runner: "acme/runner/stub/1", roles: { worker: { manual: true }, lead: { manual: true } } }, initialCases: [$CASES] } as never);
TS
  tl host --once >"$W/host.out" 2>&1 || { echo "HOST_FAILED"; sed -n 1,3p "$W/host.out"; return 1; }
}
open() { printf '{ kind: "open", protocol: "%s", data: {} }' "$1"; }
yesno() { if "$@" >/dev/null 2>&1; then echo yes; else echo no; fi; }
status_has() { tl status --json | jq -e --arg g "$1" --arg c "$2" '.[$g] // [] | map(.case) | index($c) != null'; }
show_turn() { SEAT=$1 tl show | grep -q '^your turn'; }
body() {
case "$SECTION" in
  closed-ask)
    start "$(open talk)" || return
    printf '{"to":"lead","kind":"ask","payload":{"text":"ping"}}' > "$W/team/ask.json"
    tl send c-000001 ask.json --as worker >"$W/send.out" 2>&1
    echo "open-case: show-your-turn=$(yesno show_turn acme/s-000001) status-your-turn=$(yesno status_has yourTurn c-000001)"
    printf '{"text":"done"}' > "$W/team/note.json"
    SEAT=acme/s-000002 tl answer c-000001 note.json >"$W/answer.out" 2>&1
    echo "case: $(tl cases --all --json | jq -r '.rows[] | select(.case=="c-000001") | .phase')"
    echo "closed-case: show-your-turn=$(yesno show_turn acme/s-000001) status-your-turn=$(yesno status_has yourTurn c-000001)"
    echo "replay: $(tl replay 2>&1 | grep -oE '^REPLAY_OK acme')" ;;
  waits-on)
    start "$(open talk), $(open talk)" || return
    tl wait c-000002 --on c-000001 --reason r --as worker >"$W/wait.out" 2>&1
    echo "status-waiting-lists-c-000002: $(yesno status_has waiting c-000002)"
    echo "status-says: $(tl status | grep 'c-000002' | grep -oE 'waiting on c-000001 \(open\)')"
    echo "cases-waits-on-names-c-000001: $(tl cases | grep 'c-000002' | grep -q 'c-000001' && echo yes || echo no)"
    echo "case-waits-on-names-c-000001: $(tl case c-000002 | grep -E '^waiting on' | grep -q 'c-000001' && echo yes || echo no)"
    echo "actionable-c-000001-waits-on-worker: $(tl cases | grep 'c-000001' | grep -q 'worker' && echo yes || echo no)" ;;
  idle)
    start "$(open chat)" || return
    echo "status-idle-lists-chat: $(yesno status_has idle c-000001)"
    echo "status-waiting-lists-chat: $(yesno status_has waiting c-000001)"
    echo "status-running-lists-chat: $(yesno status_has running c-000001)"
    echo "text-idle-heading-lists-chat: $(tl status | awk '/^idle/{g=1;next} /^[a-z]/{g=0} g && /c-000001/{f=1} END{print f?"yes":"no"}')"
    echo "seat-still-offered-optional-step: $(SEAT=acme/s-000001 tl show | grep -q "^optional" && echo yes || echo no)" ;;
  standby)
    start "$(open stand)" || return
    echo "status-idle-lists-stand: $(yesno status_has idle c-000001)"
    echo "status-running-lists-stand: $(yesno status_has running c-000001)"
    echo "bot-seat-woken: $(sqlite3 "$TRAIL" "select count(*) > 0 from facts where payload like '%thread-s-%'" | sed 's/1/yes/;s/0/no/')" ;;
  running-age)
    start "$(open job)" || return
    printf '{"text":"go"}' > "$W/team/note.json"
    SEAT=acme/s-000001 tl answer c-000001 note.json >"$W/answer.out" 2>&1
    sleep 6
    tl host --once >"$W/host2.out" 2>&1
    echo "status-running-lists-job: $(yesno status_has running c-000001)"
    echo "state-age-at-least-6s: $(tl cases --json | jq -r '.rows[0].ageMs >= 6000' | sed 's/true/yes/;s/false/no/')"
    echo "running-age-counts-from-turn-start: $(tl status --json | jq -r '.running[0].ageMs < 4000' | sed 's/true/yes/;s/false/no/')" ;;
  patches)
    bad=0; for p in .claude/skills/core-formal/mutants/*.patch; do git apply --check "$p" >/dev/null 2>&1 || { bad=1; echo "patch broken: $p"; }; done
    [ "$bad" = 0 ] && echo "mutant patches apply" ;;
  *) echo "unknown section $SECTION"; exit 2 ;;
esac
}
body 2>&1
