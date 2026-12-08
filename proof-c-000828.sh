set -eu
S=.claude/skills/verify/scripts/verify.sh
$S build >/dev/null
out=$($S new c828)
RUN=$(printf '%s\n' "$out" | sed -n 's/^run dir: //p')
SCRATCH=$(printf '%s\n' "$out" | sed -n 's/^scratch: //p')
git show FETCH_HEAD:crates/telar-scenario/tests/fixtures/proof-c-000828-at-limit.scenario.json > "$SCRATCH/at-limit.scenario.json"
$S installation "$RUN" p at-limit.scenario.json >/dev/null
$S in "$RUN" p init init ./installation.mjs >/dev/null
$S in "$RUN" p test test
