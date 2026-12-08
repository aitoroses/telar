#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
wrapper="$repo/scripts/worker-budget.sh"
fail() { echo "worker-budget test failed: $1" >&2; exit 1; }

clean_env=(
  env
  -u CI
  -u TELAR_WORKERS
  -u TELAR_EXPLORE_WORKERS
  -u TELAR_EXPLORE_SLOTS
  -u TELAR_DETECTED_CORES
  -u CARGO_BUILD_JOBS
  -u NEXTEST_TEST_THREADS
  -u RUST_TEST_THREADS
  -u RAYON_NUM_THREADS
)

dump_budget() {
  "${clean_env[@]}" "$@" "$wrapper" bash -c \
    'printf "%s %s %s %s %s\n" "$TELAR_EXPLORE_WORKERS" "$CARGO_BUILD_JOBS" "$NEXTEST_TEST_THREADS" "$RUST_TEST_THREADS" "$RAYON_NUM_THREADS"'
}

assert_budget() {
  local label="$1" expected="$2"
  shift 2
  local actual
  actual="$(dump_budget "$@")"
  [ "$actual" = "$expected" ] || fail "$label: expected '$expected', got '$actual'"
}

assert_exit2() {
  local label="$1"
  shift
  local status=0
  "${clean_env[@]}" "$@" >/dev/null 2>&1 || status=$?
  [ "$status" -eq 2 ] || fail "$label: expected exit 2, got $status"
}

assert_budget "2 cores default slots" "1 1 1 1 1" TELAR_DETECTED_CORES=2
assert_budget "1 core floor" "1 1 1 1 1" TELAR_DETECTED_CORES=1
assert_budget "4 cores default slots" "2 2 2 2 2" TELAR_DETECTED_CORES=4
assert_budget "8 cores default slots" "4 4 4 4 4" TELAR_DETECTED_CORES=8
assert_budget "18 cores capped at 4" "4 4 4 4 4" TELAR_DETECTED_CORES=18
assert_budget "18 cores 6 slots" "3 3 3 3 3" TELAR_DETECTED_CORES=18 TELAR_EXPLORE_SLOTS=6
assert_budget "18 cores 1 slot local still capped at 4" "4 4 4 4 4" TELAR_DETECTED_CORES=18 TELAR_EXPLORE_SLOTS=1
assert_budget "4 cores CI=true uses all cores" "4 4 4 4 4" CI=true TELAR_DETECTED_CORES=4
assert_budget "8 cores CI=true uses all cores" "8 8 8 8 8" CI=true TELAR_DETECTED_CORES=8
assert_budget "18 cores CI=true uses all cores" "18 18 18 18 18" CI=true TELAR_DETECTED_CORES=18
assert_budget "CI=true honours explicit TELAR_WORKERS" "2 2 2 2 2" CI=true TELAR_DETECTED_CORES=8 TELAR_WORKERS=2
assert_budget "TELAR_WORKERS wins over all" "3 3 3 3 3" TELAR_DETECTED_CORES=18 TELAR_WORKERS=3
assert_budget "TELAR_EXPLORE_WORKERS budget" "5 5 5 5 5" TELAR_DETECTED_CORES=18 TELAR_EXPLORE_WORKERS=5
assert_budget "CARGO_BUILD_JOBS budget" "6 6 6 6 6" TELAR_DETECTED_CORES=18 CARGO_BUILD_JOBS=6
assert_budget "NEXTEST_TEST_THREADS budget" "7 7 7 7 7" TELAR_DETECTED_CORES=18 NEXTEST_TEST_THREADS=7
assert_budget "RUST_TEST_THREADS budget" "3 3 3 3 3" TELAR_DETECTED_CORES=18 RUST_TEST_THREADS=3
assert_budget "per-tool overrides preserved with TELAR_WORKERS" "2 5 6 7 8" \
  TELAR_DETECTED_CORES=18 TELAR_WORKERS=3 TELAR_EXPLORE_WORKERS=2 CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=6 RUST_TEST_THREADS=7 RAYON_NUM_THREADS=8
assert_budget "per-tool override preserved when fallback picked" "3 5 3 3 9" \
  TELAR_DETECTED_CORES=18 TELAR_WORKERS=3 CARGO_BUILD_JOBS=5 RAYON_NUM_THREADS=9
assert_budget "NEXTEST_TEST_THREADS=num-cpus ignored for budget and kept" "2 2 num-cpus 2 2" \
  TELAR_DETECTED_CORES=4 NEXTEST_TEST_THREADS=num-cpus
assert_budget "NEXTEST_TEST_THREADS=num-cpus falls through to RUST_TEST_THREADS" "3 3 num-cpus 3 3" \
  TELAR_DETECTED_CORES=18 NEXTEST_TEST_THREADS=num-cpus RUST_TEST_THREADS=3

assert_exit2 "no command" "$wrapper"
assert_exit2 "TELAR_WORKERS=0" TELAR_WORKERS=0 "$wrapper" true
assert_exit2 "TELAR_WORKERS=abc" TELAR_WORKERS=abc "$wrapper" true
assert_exit2 "TELAR_WORKERS=-1" TELAR_WORKERS=-1 "$wrapper" true
assert_exit2 "TELAR_EXPLORE_WORKERS=0" TELAR_EXPLORE_WORKERS=0 "$wrapper" true
assert_exit2 "TELAR_EXPLORE_WORKERS=foo" TELAR_EXPLORE_WORKERS=foo "$wrapper" true
assert_exit2 "TELAR_EXPLORE_SLOTS=0" TELAR_EXPLORE_SLOTS=0 "$wrapper" true
assert_exit2 "TELAR_EXPLORE_SLOTS=bad" TELAR_EXPLORE_SLOTS=bad "$wrapper" true
assert_exit2 "CI=true still rejects bad TELAR_EXPLORE_SLOTS" CI=true TELAR_EXPLORE_SLOTS=0 "$wrapper" true

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"

printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "$CARGO_BUILD_JOBS:$*" >>"$BUDGET_LOG/cargo"' >"$work/bin/cargo"
printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "$*" >>"$BUDGET_LOG/ast-grep"' >"$work/bin/ast-grep"
printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "{\"cycles\":[]}"' >"$work/bin/ast-bro"
printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "$*" >>"$BUDGET_LOG/pnpm"' >"$work/bin/pnpm"
chmod +x "$work/bin/cargo" "$work/bin/ast-grep" "$work/bin/ast-bro" "$work/bin/pnpm"

check_lint_forwarding() {
  local label="$1" expected="$2"
  shift 2
  local logdir="$work/log-$expected"
  rm -rf "$logdir"
  mkdir -p "$logdir"
  "${clean_env[@]}" "$@" PATH="$work/bin:$PATH" BUDGET_LOG="$logdir" \
    just --justfile "$repo/justfile" --working-directory "$repo" lint >/dev/null
  grep -q "^${expected}:clippy " "$logdir/cargo" || fail "$label: cargo clippy did not receive CARGO_BUILD_JOBS=$expected"
  grep -q "^${expected}:check " "$logdir/cargo" || fail "$label: cargo check did not receive CARGO_BUILD_JOBS=$expected"
  grep -q "^${expected}:run " "$logdir/cargo" || fail "$label: telar-source-check did not receive CARGO_BUILD_JOBS=$expected"
  grep -q "^--dir packages/telar lint --threads=${expected}$" "$logdir/pnpm" ||
    fail "$label: pnpm lint did not receive --threads=$expected"
  local scans
  scans="$(grep '^scan ' "$logdir/ast-grep" || true)"
  [ -n "$scans" ] || fail "$label: just lint ran no ast-grep scan"
  while IFS= read -r line; do
    case "$line" in
      "scan --threads $expected "*) ;;
      *) fail "$label: ast-grep scan missing --threads $expected: '$line'" ;;
    esac
  done <<<"$scans"
}

check_lint_forwarding "just lint forwards explicit TELAR_WORKERS" 1 TELAR_WORKERS=1
check_lint_forwarding "just lint forwards local core/slot default" 2 TELAR_DETECTED_CORES=4

echo "worker-budget: core/slot defaults, CI mode, precedence, overrides, lint forwarding, and invalid-arg checks ok"
