#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
holders=()
waited=()
cleanup() {
  for go in "$work"/go.*; do
    if [ -p "$go" ]; then printf 'go\n' 1<>"$go"; fi
  done
  kill ${holders[@]+"${holders[@]}"} 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
lock="$work/telar-explore.lock"
locked=(env TELAR_EXPLORE_LOCK="$lock" TELAR_EXPLORE_SLOTS=2 "$repo/scripts/explore-lock.sh")
run() { "${locked[@]}" "$@"; }
fail() { echo "explore-lock test failed: $1" >&2; exit 1; }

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

mkfifo "$work/held" "$work/go.1" "$work/go.2" "$work/third.err"
exec 3<>"$work/held"

hold() {
  {
    "${locked[@]}" bash -c 'exec 4<>"$2" && printf "%s\n" "$PPID" >"$1" && read -r _ <&4' \
      _ "$work/held" "$work/go.$1" 2>"$work/held" || true
    printf 'exited\n' >"$work/held"
  } &
  holders+=("$!")
  waited+=("$!")
}
hold 1
hold 2
read -r first <&3
read -r second <&3
for line in "$first" "$second"; do
  case "$line" in
    exited) fail "a holder exited before it held a slot" ;;
    waiting*) fail "a holder waited: $line" ;;
  esac
done
held="$(cat "$lock.1/pid" "$lock.2/pid" | sort | tr '\n' ' ')"
[ "$held" = "$(printf '%s\n' "$first" "$second" | sort | tr '\n' ' ')" ] ||
  fail "two holders did not hold both slots at once: slots hold '$held', holders are $first and $second"

exec 4<>"$work/third.err"
"${locked[@]}" echo proceeded >"$work/out" 2>"$work/third.err" &
third=$!
holders+=("$third")
read -r wait_a <&4
read -r wait_b <&4
[ ! -s "$work/out" ] || fail "third holder ran while both slots were held"
for slot in 1 2; do
  pid="$(cat "$lock.$slot/pid")"
  printf '%s\n%s\n' "$wait_a" "$wait_b" |
    grep -Eq "^waiting for $lock\.$slot held by pid $pid \(.+\)$" ||
    fail "third holder: no wait line for slot $slot held by pid $pid"
done

printf 'go\n' 1<>"$work/go.1"
printf 'go\n' 1<>"$work/go.2"
wait "$third"
[ "$(cat "$work/out")" = "proceeded" ] || fail "third holder: unexpected stdout"
for _ in 1 2; do
  read -r gone <&3
  [ "$gone" = "exited" ] || fail "a holder reported '$gone' after release"
done
wait "${waited[@]}"
holders=()
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "a lock remained after release"

echo "explore-lock: two slots held at once, a third waits, stale-pid recovery ok"
