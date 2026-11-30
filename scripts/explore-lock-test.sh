#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
lock="$work/telar-explore.lock"

bash -c 'exit 0' &
dead_pid=$!
wait "$dead_pid"

mkdir "$lock"
printf '%s\n' "$dead_pid" >"$lock/pid"
out="$(TELAR_EXPLORE_LOCK="$lock" "$repo/scripts/explore-lock.sh" echo recovered)"
[ "$out" = "recovered" ] || { echo "stale lock test failed: got '$out'" >&2; exit 1; }
[ ! -e "$lock" ] || { echo "stale lock test failed: lock remained" >&2; exit 1; }

TELAR_EXPLORE_LOCK="$lock" "$repo/scripts/explore-lock.sh" sleep 2 &
holder=$!
for _ in $(seq 1 20); do
  [ -f "$lock/pid" ] && break
  sleep 0.1
done
[ -f "$lock/pid" ] || { echo "live lock test failed: holder did not write pid" >&2; kill "$holder" 2>/dev/null || true; exit 1; }

TELAR_EXPLORE_LOCK="$lock" "$repo/scripts/explore-lock.sh" echo proceeded >"$work/out" 2>"$work/err"
wait "$holder"

[ "$(cat "$work/out")" = "proceeded" ] || { echo "live lock test failed: unexpected stdout" >&2; exit 1; }
lines="$(wc -l <"$work/err" | tr -d ' ')"
[ "$lines" = "1" ] || { echo "live lock test failed: expected 1 wait line, got $lines" >&2; cat "$work/err" >&2; exit 1; }
grep -qF -- "waiting for $lock held by pid " "$work/err" || { echo "live lock test failed: unexpected wait message" >&2; cat "$work/err" >&2; exit 1; }
grep -Eq ' held by pid [0-9]+ \(.+\)$' "$work/err" || { echo "live lock test failed: unexpected pid/cmd format" >&2; cat "$work/err" >&2; exit 1; }
[ ! -e "$lock" ] || { echo "live lock test failed: lock remained after release" >&2; exit 1; }

echo "explore-lock: stale-pid recovery and wait message ok"
