#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
lock="$work/telar-explore.lock"
run() { TELAR_EXPLORE_LOCK="$lock" TELAR_EXPLORE_SLOTS=2 "$repo/scripts/explore-lock.sh" "$@"; }
fail() { echo "explore-lock test failed: $1" >&2; [ ! -s "$work/err" ] || cat "$work/err" >&2; exit 1; }

bash -c 'exit 0' &
dead_pid=$!
wait "$dead_pid"

for slot in 1 2; do
  mkdir "$lock.$slot"
  printf '%s\n' "$dead_pid" >"$lock.$slot/pid"
done
out="$(run echo recovered)"
[ "$out" = "recovered" ] || fail "stale slots: got '$out'"
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "stale slots: a lock remained"

run sleep 3 &
first=$!
run sleep 3 &
second=$!
for _ in $(seq 1 30); do
  [ -f "$lock.1/pid" ] && [ -f "$lock.2/pid" ] && break
  sleep 0.1
done
[ -f "$lock.1/pid" ] && [ -f "$lock.2/pid" ] || { kill "$first" "$second" 2>/dev/null || true; fail "two holders did not hold both slots at once"; }

run echo proceeded >"$work/out" 2>"$work/err"
wait "$first" "$second"

[ "$(cat "$work/out")" = "proceeded" ] || fail "third holder: unexpected stdout"
lines="$(wc -l <"$work/err" | tr -d ' ')"
[ "$lines" = "2" ] || fail "third holder: expected 2 wait lines, got $lines"
for slot in 1 2; do
  grep -Eq "^waiting for $lock\.$slot held by pid [0-9]+ \(.+\)$" "$work/err" || fail "third holder: no wait line for slot $slot"
done
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "a lock remained after release"

echo "explore-lock: two slots held at once, a third waits, stale-pid recovery ok"
