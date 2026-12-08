#!/usr/bin/env bash
set -uo pipefail
S=.claude/skills/verify/scripts/verify.sh
$S build >/dev/null
RUN="$($S new wake-fail | sed -n 's/^run dir: //p')"
SC="$(cat "$RUN/scratch")"
trap '$S cleanup "$RUN" >/dev/null' EXIT
quiet() { "$S" "$@" >/dev/null 2>&1; }
view() { $S in "$RUN" h "$1" status --json | sed -n '/^{/p'; }
$S installation "$RUN" h wake-fail.scenario.json >/dev/null
sed -i.bak 's|if (frame.point === "runner:wake") return answer(.*|if (frame.point === "runner:wake") return { type: "error", id: frame.id, code: "WAKE_BROKEN", message: "socket gone" };|' "$SC/h/installation.mjs"
quiet in "$RUN" h init init ./installation.mjs
quiet configure "$RUN" h wake-fail.settings.js
sed -i.bak 's|lead: { manual: true }|lead: { manual: false }|; s|^    roles: {|    runner: "fixture/runner/stub/1", roles: {|' "$SC/h/telar.config.ts"
quiet in "$RUN" h resume resume fixture
for i in 1 2 3 4 5 6; do quiet in "$RUN" h "pass$i" host --once; done
for i in 1 2 3; do grep -q 'socket gone' "$RUN/pass$i.stderr" && echo "pass $i reports the error: yes" || echo "pass $i reports the error: no"; done
echo "error lines on passes 4-6: $(cat "$RUN"/pass[4-6].stderr | grep -c 'socket gone')"
view sj | jq -r '"stuckSeats: \(.stuckSeats | length), seat: \(.stuckSeats[0].seat), thread: \(.stuckSeats[0].thread), error names the failure: \((.stuckSeats[0].error // "") | contains("socket gone"))"'
$S in "$RUN" h st status | sed -n '/^stuck seats/,/^$/p' | grep -c 'socket gone' | sed 's/^/text rows under stuck seats with the error: /'
$S in "$RUN" h st2 status | sed -n '/^working now/,/^$/p' | grep -c 's-000001' | sed 's/^/text rows under working now for the seat: /'
before="$(view sj1 | jq -r '.stuckSeats | length')"
echo '{"head":"abc"}' >"$SC/h/good.json"
VERIFY_SEAT=fixture/s-000001 $S in "$RUN" h ans answer c-000001 good.json | grep -o 'ANSWER_RECORDED c-000001 s-000001'
for i in 7 8; do quiet in "$RUN" h "pass$i" host --once; done
view sj2 | jq -r --arg before "$before" '"stuckSeats before: \($before), after the work cleared: \(.stuckSeats | length)"'
