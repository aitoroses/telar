#!/usr/bin/env bash
set -uo pipefail
S=.claude/skills/verify/scripts/verify.sh
$S build >/dev/null
RUN="$($S new cancel-admit | sed -n 's/^run dir: //p')"
SC="$(cat "$RUN/scratch")"
trap '$S cleanup "$RUN" >/dev/null' EXIT
try() {
    local name="$1" filter="$2" out
    jq "$filter" "$SC/cancel-children-live.spec.json" >"$SC/$name.spec.json"
    sed "s/cancel-children-live.spec.json/$name.spec.json/" "$SC/cancel-children-live.scenario.json" >"$SC/$name.scenario.json"
    $S installation "$RUN" "$name" "$name.scenario.json" >/dev/null
    $S in "$RUN" "$name" "$name-init" init ./installation.mjs >/dev/null
    out="$($S in "$RUN" "$name" "$name-test" test 2>&1)"
    if grep -q '^PASSED test 0' <<<"$out"; then echo "$name: admitted"; else echo "$name: refused"; fi
}
try valid '.'
try non-final '.protocols.outcome.steps[0].then += [{"kind":"cancel-children","reason":{"$literal":"x"}}]'
try duplicate '.protocols.outcome.steps[1].then += [{"kind":"cancel-children","reason":{"$literal":"x"}}]'
try with-open-child '.protocols.outcome.steps[1].then += [{"kind":"open-child","protocol":"consult","forRole":"owner","dataMap":{}}]'
try empty-reason '.protocols.outcome.steps[1].then = [{"kind":"cancel-children","reason":{"$literal":""}}]'
try number-reason '.protocols.outcome.steps[1].then = [{"kind":"cancel-children","reason":{"$literal":5}}]'
