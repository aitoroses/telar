#!/usr/bin/env bash
set -uo pipefail
S=.claude/skills/verify/scripts/verify.sh
mode="${1:?warn|json|nohook|degrade|other-verbs}"
out="$($S new "check-warn-$mode")"
RUN="$(sed -n 's/^run dir: //p' <<<"$out")"
SCRATCH="$(sed -n 's/^scratch: //p' <<<"$out")"
trap '$S cleanup "$RUN" >/dev/null 2>&1' EXIT
cp .claude/skills/verify/fixtures/warn*.fills.js "$SCRATCH/"
fills=warn.fills.js
[ "$mode" = degrade ] || [ "$mode" = other-verbs ] && fills=warn-fail.fills.js
if [ "$mode" = nohook ]; then
  $S installation "$RUN" d host.scenario.json >/dev/null
else
  $S installation "$RUN" d --fills "$fills" host.scenario.json >/dev/null
fi
$S in "$RUN" d init init ./installation.mjs >/dev/null
case "$mode" in
  warn|nohook|degrade) $S in "$RUN" d chk check ;;
  json)
    $S in "$RUN" d res resume guild >/dev/null
    $S in "$RUN" d chk check --all --json >/dev/null
    jq -c '[.. | objects | .warnings? // empty | length] | add' "$RUN/chk.stdout" ;;
  other-verbs)
    $S in "$RUN" d t test | grep -E '^TESTED|exit='
    $S in "$RUN" d h host --once | grep -E 'exit=' ;;
esac
