set -u
SECTION=${1:?section}
S=.claude/skills/verify/scripts/verify.sh
F=.claude/skills/verify/fixtures
LOG=$(mktemp)
body() {
$S build >/dev/null || exit 1
out=$($S new c842)
RUN=$(printf '%s\n' "$out" | sed -n 's/^run dir: //p')
SCRATCH=$(printf '%s\n' "$out" | sed -n 's/^scratch: //p')
TRAIL="$SCRATCH/xdg-data/telar/fixture/trail.sqlite"
jq 'del(.governedBy) | .protocols.p.withdraw={"roles":["lead"],"states":["open"],"then":[]}' $F/host.spec.json > "$SCRATCH/host.spec.json"
cp $F/host.scenario.json "$SCRATCH/h.scenario.json"
sed 's|project: "beta" } },|project: "beta" } },\n  { kind: "open", protocol: "p", data: { project: "gamma" } },|' $F/host.settings.js > "$SCRATCH/three.settings.js"
$S installation "$RUN" h h.scenario.json >/dev/null
$S in "$RUN" h init init ./installation.mjs >/dev/null
$S configure "$RUN" h three.settings.js >/dev/null
$S in "$RUN" h host host --once >/dev/null
as() { VERIFY_SEAT=fixture/$1; export VERIFY_SEAT; shift; }
t() { n=$1; shift; $S in "$RUN" h "$n" "$@" 2>&1 | grep -oE '\([A-Z_]+\)|exit=[0-9]+' | tr '\n' ' '; echo; }
as s-000002
echo "wait-recorded:"; t w1 wait c-000002 --on c-000001 --reason "needs the first project"
as s-000001
echo "wait-cycle:"; t w2 wait c-000001 --on c-000002
printf '{"head":"x"}\n' > "$SCRATCH/h/ans.json"
as s-000003
$S in "$RUN" h a3 answer c-000003 ans.json >/dev/null
echo "withdraw-wrong-state:"; t d1 withdraw c-000003
echo "wait-by-other-seat:"; as s-000003; t w4 wait c-000002 --on c-000003 | grep -oE "[(][A-Z_]+[)] exit=[0-9]+"
as s-000001
$S in "$RUN" h a1 answer c-000001 ans.json >/dev/null
touch "$SCRATCH/checks.green"
unset VERIFY_SEAT
$S in "$RUN" h host2 host --once >/dev/null
echo "wait-cleared-with-close:"
sqlite3 "$TRAIL" "select group_concat(kind,',') from (select kind from facts where kind in ('case-wait-recorded','case-wait-cleared','case-closed') and case_id in ('c-000001','c-000002') order by kind)"
as s-000002
echo "wait-on-ended:"; t w3 wait c-000002 --on c-000001 | grep -oE 'exit=[0-9]+'
as s-000002
echo "withdraw:"; t d2 withdraw c-000002 --reason "no longer needed"
echo "withdraw-facts:"
sqlite3 "$TRAIL" "select group_concat(kind,',') from (select kind from facts where case_id='c-000002' and kind in ('case-withdrawn','case-cancelled') order by kind)"
unset VERIFY_SEAT
echo "replay:"; $S in "$RUN" h r replay 2>&1 | grep -oE 'REPLAY_OK [a-z]+'
git show FETCH_HEAD:crates/telar-scenario/tests/fixtures/proof-c-000842-withdraw-declared.scenario.json > "$SCRATCH/wd.scenario.json"
$S installation "$RUN" s wd.scenario.json >/dev/null
$S in "$RUN" s sinit init ./installation.mjs >/dev/null
echo "scenario:"; $S in "$RUN" s stest test 2>&1 | grep -oE 'TESTED .*'
}
body >"$LOG" 2>&1
grep -A1 "^$SECTION:\$" "$LOG" | tail -1
