#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
holders=()
trap 'kill ${holders[@]+"${holders[@]}"} 2>/dev/null || true; rm -rf "$work"' EXIT
lock="$work/telar-explore.lock"
locked=(env TELAR_EXPLORE_LOCK="$lock" TELAR_EXPLORE_SLOTS=2 "$repo/scripts/explore-lock.sh")
run() { "${locked[@]}" "$@"; }
fail() {
  echo "explore-lock test failed: $1" >&2
  {
    echo "--- dump"; ls -la "$work" "$lock".* 2>&1
    for f in "$lock".*/pid "$lock".*/pid.*; do [ -e "$f" ] && echo "$f=$(cat "$f")"; done
    for f in "$work"/hold.* "$work"/ready.* "$work"/err; do [ -e "$f" ] && echo "$f: $(cat "$f")"; done
    echo "holders=${holders[*]}"; ps -o pid,ppid,stat,args -p "$(printf '%s,' "${holders[@]}" | sed 's/,$//')" 2>&1
    ps -eo pid,ppid,args | grep -E 'explore-lock|bash -c touch' | grep -v grep
  } >&2
  exit 1
}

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

hold() {
  "${locked[@]}" bash -c 'touch "$1" && until [ -e "$2" ] || [ ! -d "${2%/*}" ]; do sleep 0.1; done' \
    _ "$work/ready.$1" "$work/go" 2>"$work/hold.$1" &
  holders+=("$!")
}
until_ready() {
  until [ -e "$work/ready.$1" ]; do
    [ ! -s "$work/hold.$1" ] || fail "holder $1 waited: $(cat "$work/hold.$1")"
    kill -0 "${holders[$1 - 1]}" 2>/dev/null || [ -e "$work/ready.$1" ] || fail "holder $1 exited before it held a slot"
    sleep 0.1
  done
}
hold 1
hold 2
until_ready 1
until_ready 2
[ -f "$lock.1/pid" ] && [ -f "$lock.2/pid" ] || fail "two holders did not hold both slots at once"

"${locked[@]}" echo proceeded >"$work/out" 2>"$work/err" &
third=$!
holders+=("$third")
wait_lines() { wc -l <"$work/err" | tr -d ' '; }
until [ "$(wait_lines)" -ge 2 ]; do
  [ ! -s "$work/out" ] || fail "third holder ran while both slots were held"
  kill -0 "$third" 2>/dev/null || [ "$(wait_lines)" -ge 2 ] || fail "third holder exited with $(wait_lines) wait lines"
  sleep 0.1
done
touch "$work/go"
wait "${holders[@]}"
holders=()

[ "$(cat "$work/out")" = "proceeded" ] || fail "third holder: unexpected stdout"
lines="$(wc -l <"$work/err" | tr -d ' ')"
[ "$lines" = "2" ] || fail "third holder: expected 2 wait lines, got $lines"
for slot in 1 2; do
  grep -Eq "^waiting for $lock\.$slot held by pid [0-9]+ \(.+\)$" "$work/err" || fail "third holder: no wait line for slot $slot"
done
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "a lock remained after release"

echo "explore-lock: two slots held at once, a third waits, stale-pid recovery ok"
