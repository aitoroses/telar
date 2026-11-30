#!/usr/bin/env bash
# Proof for telar#139 K1-K3, written from the order before the build exists.
# Usage: proof/telar-139/proof.sh <head-ref> [pr-number]
# Runs in a throwaway worktree of <head-ref>. Every seeded violation is reset
# before the next one. Exit 0 only when every scenario passes.
set -uo pipefail

head_ref=${1:?usage: proof.sh <head-ref> [pr-number]}
pr=${2:-}
repo=$(git rev-parse --show-toplevel)
git -C "$repo" fetch -q origin main
base=$(git -C "$repo" merge-base "$head_ref" origin/main)
wt=$(mktemp -d)/head
git -C "$repo" worktree add -q --detach "$wt" "$head_ref"
trap 'git -C "$repo" worktree remove --force "$wt"' EXIT
cd "$wt" || exit 2
export TELAR_MAIN=origin/main
pnpm --dir packages/telar install --frozen-lockfile >/dev/null 2>&1 || { echo "packages/telar install failed"; exit 2; }
log=$(mktemp -d)
fails=0

pass() { echo "PASS $1"; }
fail() { echo "FAIL $1: $2"; fails=$((fails + 1)); }
reset() { git checkout -q -- . && git clean -qfd -e node_modules -e target; }
# expect_red <id> <needle> <cmd...>: cmd must exit non-zero and print needle.
expect_red() {
  local id=$1 needle=$2; shift 2
  "$@" >"$log/$id" 2>&1
  local status=$?
  if [ "$status" -eq 0 ]; then
    fail "$id" "exited 0 on a seeded violation (log $log/$id)"
  elif [ "$status" -ge 126 ]; then
    fail "$id" "could not run (exit $status, log $log/$id)"
  elif ! grep -qiF -- "$needle" "$log/$id"; then
    fail "$id" "red, but the output does not name '$needle' (log $log/$id)"
  else
    pass "$id"
  fi
  reset
}
expect_green() {
  local id=$1; shift
  if "$@" >"$log/$id" 2>&1; then pass "$id"; else fail "$id" "exited non-zero (log $log/$id)"; fi
}
changed() { git diff --quiet "$base" HEAD -- "$1" && return 1 || return 0; }

# ---- S: structure the order names -------------------------------------------
# S1 K3 has one rule file and one rule test.
if [ -f rules/effect-subpath.yml ] && [ "$(yq '.language' rules/effect-subpath.yml)" = typescript ]; then
  pass S1-rule-file
else
  fail S1-rule-file "rules/effect-subpath.yml missing or not language typescript"
fi
rt=$(rg -l '^id: effect-subpath' rule-tests/ 2>/dev/null | head -1)
if [ -n "$rt" ] && [ "$(yq '.invalid | length' "$rt")" -ge 4 ] && [ "$(yq '.valid | length' "$rt")" -ge 1 ] \
  && yq '.invalid[]' "$rt" | rg -q '^export' && yq '.invalid[]' "$rt" | rg -q 'import\(' \
  && [ "$(yq '[.invalid[] | select(test("\n"))] | length' "$rt")" -ge 1 ] \
  && yq '.valid[]' "$rt" | rg -qF 'effect/'; then
  pass S1-rule-test
else
  fail S1-rule-test "rule test must hold bare, export-from, multi-line and dynamic-import failing cases and an effect/<sub> passing case"
fi

# S2 the standalone score CI job is gone and CI does not run the score team inline.
if [ "$(yq '.jobs | has("score")' .github/workflows/ci.yml)" = false ] \
  && ! rg -q 'examples/score|new-team|telar init' .github/workflows/; then
  pass S2-no-score-job
else
  fail S2-no-score-job "ci.yml still has a score job or runs the score team outside just"
fi

# S3 the score check runs one way: a line of the existing `test` recipe; no new recipe.
if just --show test | rg -q 'examples/score/check\.sh' && [ -x examples/score/check.sh ] \
  && git diff --quiet "$base" HEAD -- scripts/just-recipes.txt \
  && ! rg -q 'examples/score/check\.sh' .github scripts lefthook.yml; then
  pass S3-one-home
else
  fail S3-one-home "check.sh must be executable, called only from the test recipe, with scripts/just-recipes.txt unchanged"
fi

# S4 the lockfile installs frozen under the pinned pnpm; versions, bundle and lock unchanged.
s4=ok
for f in examples/score/package.json examples/score/installation.ts examples/score/installation.mjs examples/score/telar.lock; do
  changed "$f" && { s4="$f changed"; break; }
done
rg -q "effect@4\.1\.7" examples/score/pnpm-lock.yaml || s4="lockfile no longer pins effect 4.1.7"
rg -q "rolldown@1\.3\.4" examples/score/pnpm-lock.yaml || s4="lockfile no longer pins rolldown 1.3.4"
[ "$(pnpm --version)" = 12.21.0 ] || s4="pnpm is $(pnpm --version), not the pinned 12.21.0"
if [ "$s4" = ok ] && pnpm --dir examples/score install --frozen-lockfile >"$log/S4" 2>&1; then
  pass S4-frozen-lockfile
else
  fail S4-frozen-lockfile "${s4/#ok/frozen install failed (log $log/S4)}"
fi

# S5 no bare `effect` import anywhere on head, by the rule and by an independent search.
if [ -z "$(ast-grep scan --filter '^effect-subpath' --json=stream 2>/dev/null)" ] \
  && ! rg -n --glob '*.{ts,mts}' -e "from\s+['\"]effect['\"]" -e "import\s*\(\s*['\"]effect['\"]\s*\)" -e "^import\s+['\"]effect['\"]" . \
  && [ ! -e rules/effect-subpath.failures ]; then
  pass S5-no-bare-import
else
  fail S5-no-bare-import "a bare effect import or a failures list exists on head"
fi

# S6 the README's rebuild note points at `just test`.
if rg -q 'just test' examples/score/README.md; then pass S6-readme; else fail S6-readme "README does not name just test"; fi

# ---- G: green on head -------------------------------------------------------
# G1 the score check passes and leaves the tree as it found it (telar.lock unchanged).
expect_green G1-check-sh examples/score/check.sh
if [ -z "$(git status --porcelain)" ]; then pass G1-tree-clean; else fail G1-tree-clean "check.sh left changes: $(git status --porcelain | tr '\n' ' ')"; fi
reset

# ---- K3 reds: the rule catches every bare form, in any TypeScript in the repo
k3_seed() { printf '%b\n' "$2" >>"$1"; }
# R1 the order's own seed: a bare import in installation.ts, red under `just lint`.
k3_seed examples/score/installation.ts 'import { Effect } from "effect";'
expect_red R1-lint-bare-import 'effect/Effect' just lint
# R2-R7 each form, seeded in another package or extension, red through rules.sh (the gate just lint runs).
probe=packages/telar/src/proof-probe.ts
for form in \
  "R2-export-from|export { Effect } from \"effect\";" \
  "R3-multiline|import {\n  Effect,\n  Layer,\n} from \"effect\";" \
  "R4-dynamic|export const m = await import(\"effect\");" \
  "R5-type-only|import type { Effect } from \"effect\";" \
  "R6-side-effect|import \"effect\";"; do
  id=${form%%|*}
  k3_seed "$probe" "${form#*|}"
  expect_red "$id" 'effect/Effect' scripts/rules.sh check "$base"
done
k3_seed examples/score/proof-probe.mts 'import { Effect } from "effect";'
expect_red R7-mts-file 'effect/Effect' scripts/rules.sh check "$base"
# R8 subpaths and look-alikes are not hits.
k3_seed "$probe" 'import { runSync } from "effect/Effect";\nimport * as P from "effect/Predicate";\nexport const s = "effect";\nexport const t = () => import("effect/Schema");'
expect_green R8-subpath-allowed scripts/rules.sh check "$base"
reset
# R9 the rule test is real: without the rule, `ast-grep test` fails.
rm rules/effect-subpath.yml
expect_red R9-rule-test-bites 'effect-subpath' ast-grep test --skip-snapshot-tests

# ---- K2 reds: the committed bundle is the rebuild of the locked source ------
# R10 source changed without rebundling.
printf '\nexport const proofProbe = 1;\n' >>examples/score/installation.ts
expect_red R10-source-not-rebundled 'pnpm bundle' examples/score/check.sh
# R11 a broken telar.lock entry for ./installation.mjs.
jq '(.imports[] | select(.source == "./installation.mjs") | .sha256) |= ("0" + .[1:])' examples/score/telar.lock >"$log/lock" \
  && cp "$log/lock" examples/score/telar.lock
expect_red R11-broken-lock-entry '' examples/score/check.sh

# ---- K1 red: the standalone run fails on a stale bundle ---------------------
# R12 committed bundle bytes differ from the lock.
printf '\n// stale\n' >>examples/score/installation.mjs
expect_red R12-stale-bundle '' examples/score/check.sh

# ---- G2: the whole gate on head ---------------------------------------------
expect_green G2-just-check just check

# ---- G3: CI green on the PR head, which runs check.sh on Linux (K2 determinism)
if [ -n "$pr" ]; then
  pr_head=$(gh pr view "$pr" --repo aitoroses/telar --json headRefOid -q .headRefOid)
  if [ "$pr_head" != "$(git rev-parse HEAD)" ]; then
    fail G3-ci "PR #$pr head $pr_head is not the proved head $(git rev-parse HEAD)"
  elif gh pr checks "$pr" --repo aitoroses/telar >"$log/G3" 2>&1 \
    && rg -q 'test' "$log/G3" && ! rg -q 'score' "$log/G3"; then
    pass G3-ci
  else
    fail G3-ci "CI not green, no test check, or a score check still runs (log $log/G3)"
  fi
else
  echo "SKIP G3-ci (no PR number given)"
fi

echo "---- $fails failed; logs in $log"
exit $((fails > 0))
