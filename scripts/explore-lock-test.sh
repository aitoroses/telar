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
  {
    kill ${holders[@]+"${holders[@]}"} || true
    wait ${holders[@]+"${holders[@]}"} || true
  } 2>/dev/null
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

mkfifo "$work/held" "$work/go.1" "$work/go.2" "$work/third.err" "$work/third.out"
exec 3<>"$work/held"

hold() {
  {
    "${locked[@]}" bash -c 'exec 4<>"$2" && printf "%s\n" "$PPID" >"$1" && read -r _ <&4' \
      _ "$work/held" "$work/go.$1" 2>"$work/held" || true
    printf 'exited\n' >"$work/held"
  } >/dev/null 2>&1 &
  holders+=("$!")
  waited+=("$!")
}
hold 1
hold 2
read -t 60 -r first <&3 || fail "no holder reported holding a slot in 60 s"
read -t 60 -r second <&3 || fail "only one holder reported holding a slot in 60 s"
for line in "$first" "$second"; do
  case "$line" in
    exited) fail "a holder exited before it held a slot" ;;
    waiting*) fail "a holder waited: $line" ;;
  esac
done
held="$(cat "$lock.1/pid" "$lock.2/pid" | sort | tr '\n' ' ')"
[ "$held" = "$(printf '%s\n' "$first" "$second" | sort | tr '\n' ' ')" ] ||
  fail "two holders did not hold both slots at once: slots hold '$held', holders are $first and $second"

exec 4<>"$work/third.err" 5<>"$work/third.out"
"${locked[@]}" bash -c 'printf "proceeded\n" >"$1" && printf "ran\n"' _ "$work/out" >"$work/third.out" 2>"$work/third.err" &
third=$!
holders+=("$third")
read -t 60 -r wait_a <&4 || fail "third holder printed no wait line in 60 s; did it run?"
read -t 60 -r wait_b <&4 || fail "third holder printed one wait line, not one per slot, in 60 s"
[ ! -s "$work/out" ] || fail "third holder ran while both slots were held"
for slot in 1 2; do
  pid="$(cat "$lock.$slot/pid")"
  printf '%s\n%s\n' "$wait_a" "$wait_b" |
    grep -Eq "^waiting for $lock\.$slot held by pid $pid \(.+\)$" ||
    fail "third holder: no wait line for slot $slot held by pid $pid"
done

printf 'go\n' 1<>"$work/go.1"
printf 'go\n' 1<>"$work/go.2"
read -t 60 -r ran <&5 || fail "third holder did not run in 60 s after both slots were released"
[ "$ran" = "ran" ] && [ "$(cat "$work/out")" = "proceeded" ] || fail "third holder: unexpected output '$ran'"
wait "$third"
for _ in 1 2; do
  read -t 60 -r gone <&3 || fail "a holder did not exit in 60 s after release"
  [ "$gone" = "exited" ] || fail "a holder reported '$gone' after release"
done
wait "${waited[@]}"
holders=()
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "a lock remained after release"

echo "explore-lock: two slots held at once, a third waits, stale-pid recovery ok"
