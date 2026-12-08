#!/usr/bin/env bash
set -uo pipefail
S=.claude/skills/verify/scripts/verify.sh
$S build >/dev/null
RUN="$($S new cancel-live | sed -n 's/^run dir: //p')"
SC="$(cat "$RUN/scratch")"
trap '$S cleanup "$RUN" >/dev/null' EXIT
quiet() { "$S" "$@" >/dev/null; }
$S installation "$RUN" h cancel-children-live.scenario.json >/dev/null
quiet in "$RUN" h init init ./installation.mjs
quiet configure "$RUN" h cancel-children-live.settings.js
echo '{}' >"$SC/h/e.json"
echo '{"reason":"no longer wanted"}' >"$SC/h/why.json"
quiet in "$RUN" h host1 host --once
VERIFY_SEAT=fixture/s-000001 quiet in "$RUN" h plan answer c-000001 e.json
quiet in "$RUN" h host2 host --once
VERIFY_SEAT=fixture/s-000002 quiet in "$RUN" h escalate answer c-000002 e.json
quiet in "$RUN" h host3 host --once
owner_debts() { VERIFY_SEAT=fixture/s-000002 $S in "$RUN" h "$1" show | sed -n '/^{/p' | jq -r '[.debts[].case] | sort | join(",")'; }
[ -n "$(owner_debts show-before)" ] && echo "owner has open debts before: yes"
VERIFY_SEAT=fixture/s-000001 $S in "$RUN" h withdraw answer c-000001 why.json | grep -o 'ANSWER_RECORDED c-000001 s-000001'
quiet in "$RUN" h host4 host --once
echo "owner debts after: [$(owner_debts show-after)]"
$S in "$RUN" h status status --json | sed -n '/^{/p' | jq -r '"unseated debts after: \(.debts // [] | length)"'
$S trail "$RUN" fixture >/dev/null
echo "cancelled: $(awk -F'\t' '$2=="case-cancelled"{printf "%s ", $3}' "$RUN/fixture.facts.tsv")"
awk -F'\t' '$2=="case-cancelled"{c=$1} $2=="case-closed"&&$3=="c-000001"{k=$1} END{print (k>c && c>0) ? "case-closed c-000001 after every case-cancelled: yes" : "case-closed c-000001 after every case-cancelled: no"}' "$RUN/fixture.facts.tsv"
$S in "$RUN" h replay replay | grep -o '^REPLAY_OK fixture'
quiet tamper "$RUN" fixture drop-cancel "delete from facts where seq = (select min(seq) from facts where kind = 'case-cancelled')"
$S in "$RUN" h replay-forged replay | grep -o 'REPLAY_FAILED\|exit=[0-9]*' | tr '\n' ' ' | sed 's/ $//'; echo
