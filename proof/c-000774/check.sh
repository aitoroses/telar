#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
S=.claude/skills/verify/scripts/verify.sh
P=proof/c-000774
mode="${1:?mode: update-moves | upcast-moves | refuses-elsewhere | chain-scenario}"
$S build >/dev/null
out="$($S new "c-000774-$mode")"
RUN="$(sed -n 's/^run dir: //p' <<<"$out")"
SCRATCH="$(sed -n 's/^scratch: //p' <<<"$out")"
trap '$S cleanup "$RUN" >/dev/null 2>&1 || true' EXIT
cp "$P"/*.json "$P"/*.fills.js "$SCRATCH/"
quiet() { "$@" >/dev/null; }
moves() { $S trail "$RUN" "$1" >/dev/null; awk -F'\t' '$2=="case-moved"' "$RUN/$1.facts.tsv" | wc -l | tr -d ' '; }
pending() { $S in "$RUN" h "chk-$1" check | grep -cE '^(MOVE|PINNED) ' || true; }
settings() {
  cat >"$SCRATCH/s.js" <<JS
initialCases: [{ kind: "open", protocol: "work", data: {} }],
seating: { runner: "$1/runner/stub/1", roles: { lead: { binding: "all" } } },
JS
  quiet $S configure "$RUN" h s.js
}
seed_chain() {
  quiet $S installation "$RUN" h chain1.scenario.json
  quiet $S in "$RUN" h init init ./installation.mjs
  settings fixture
  quiet $S in "$RUN" h host0 host --once
  echo '{}' >"$SCRATCH/go.json"
  VERIFY_SEAT=fixture/s-000001 quiet $S in "$RUN" h ask answer c-000001 "$SCRATCH/go.json"
  quiet $S in "$RUN" h host1 host --once
}
case "$mode" in
update-moves)
  quiet $S installation "$RUN" h chain1.scenario.json
  quiet $S in "$RUN" h init init ./installation.mjs
  quiet $S installation "$RUN" h chain2.scenario.json
  $S in "$RUN" h nt update | grep '^UPDATED telar.lock' >/dev/null
  test ! -e "$SCRATCH/xdg-data/telar/fixture/trail.sqlite"
  echo "no trail: update wrote the lock and created no trail"
  rm -rf "$SCRATCH/h" "$SCRATCH/xdg-"*
  mkdir "$SCRATCH/h"
  seed_chain
  quiet $S installation "$RUN" h chain2.scenario.json
  quiet $S in "$RUN" h upd update
  echo "case-moved after update: $(moves fixture)"
  echo "pending moves in check: $(pending a)"
  $S in "$RUN" h rep replay | grep -o '^REPLAY_OK fixture'
  ;;
upcast-moves)
  quiet $S installation "$RUN" h --fills up.fills.js up1.scenario.json
  quiet $S in "$RUN" h init init ./installation.mjs
  settings up
  quiet $S in "$RUN" h host0 host --once
  quiet $S installation "$RUN" h --fills up.fills.js up2.scenario.json
  quiet $S in "$RUN" h upd update
  echo "case-moved after update: $(moves up)"
  echo "case-moved with upcast: $(awk -F'\t' '$2=="case-moved" && $6 ~ /"upcast"/' "$RUN/up.facts.tsv" | wc -l | tr -d ' ')"
  echo "pending moves in check: $(pending a)"
  $S in "$RUN" h rep replay | grep -o '^REPLAY_OK up'
  ;;
refuses-elsewhere)
  seed_chain
  cp -R "$SCRATCH/h" "$SCRATCH/h2"
  quiet $S installation "$RUN" h2 chain2.scenario.json
  cp "$SCRATCH/h2/telar.lock" "$RUN/lock.before"
  quiet $S trail "$RUN" fixture
  cp "$RUN/fixture.facts.tsv" "$RUN/facts.before"
  res="$($S in "$RUN" h2 upd update || true)"
  echo "refusal: $(grep -o 'INSTANCE_ELSEWHERE' <<<"$res" | head -1)"
  echo "lock unchanged: $(cmp -s "$SCRATCH/h2/telar.lock" "$RUN/lock.before" && echo yes || echo no)"
  quiet $S trail "$RUN" fixture
  echo "trail unchanged: $(cmp -s "$RUN/fixture.facts.tsv" "$RUN/facts.before" && echo yes || echo no)"
  ;;
chain-scenario)
  quiet $S installation "$RUN" h chain-moves-in-one-adopt.scenario.json
  quiet $S in "$RUN" h init init ./installation.mjs
  $S in "$RUN" h t test | grep -E '^(TESTED|FAILED) ' | sed 's/ (.*//'
  ;;
*) echo "unknown mode $mode"; exit 2 ;;
esac
