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
    kill $(cat "$work"/pid.* 2>/dev/null) ${holders[@]+"${holders[@]}"} || true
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
  (set -C && printf '%s\n' "$dead_pid" >"$lock.$slot")
done
out="$(run echo recovered)"
[ "$out" = "recovered" ] || fail "stale slots: got '$out'"
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "stale slots: a lock remained"

mkfifo "$work/cycled" "$work/fair"
exec 5<>"$work/cycled" 7<>"$work/fair"
cycle() {
  while [ ! -e "$work/stop" ]; do
    "${locked[@]}" bash -c 'printf "cycled\n" >"$1" && sleep 2' _ "$work/cycled" >/dev/null 2>&1 &
    printf '%s\n' "$!" >"$work/pid.cycle.$1"
    wait "$!" || true
  done
  printf 'stopped\n' >"$work/cycled"
}
cycle 1 &
holders+=("$!")
cycle 2 &
holders+=("$!")
read -t 60 -r _ <&5 || fail "no cycling holder took a slot in 60 s"
read -t 60 -r _ <&5 || fail "only one cycling holder took a slot in 60 s"
"${locked[@]}" bash -c 'printf "fair\n" >"$1"' _ "$work/fair" >/dev/null 2>&1 &
holders+=("$!")
read -t 10 -r _ <&7 || fail "a waiter got no slot in 10 s while two holders kept releasing and retaking theirs every 2 s"
: >"$work/stop"
stopped=0
while [ "$stopped" -lt 2 ]; do
  read -t 30 -r line <&5 || fail "a cycling holder did not stop in 30 s"
  [ "$line" != stopped ] || stopped=$((stopped + 1))
done
rm -f "$work"/pid.cycle.*

mkfifo "$work/held" "$work/go.1" "$work/go.2" "$work/go.3" "$work/go.4" "$work/wait.3" "$work/dead.err"
exec 3<>"$work/held" 6<>"$work/wait.3" 8<>"$work/dead.err"

hold() {
  {
    "${locked[@]}" bash -c 'exec 4<>"$3" && : >"$4" && printf "held %s %s\n" "$2" "$PPID" >"$1" && read -r _ <&4' \
      _ "$work/held" "$1" "$work/go.$1" "$work/out.$1" 2>"$2" &
    printf '%s\n' "$!" >"$work/pid.$1"
    wait "$!" || true
    printf 'exited %s\n' "$1" >"$work/held"
  } >/dev/null 2>&1 &
  holders+=("$!")
  waited+=("$!")
}
line=""
exits=0
next_held() { read -t 60 -r line <&3 || fail "$1"; }
await_held() {
  while next_held "$2"; do
    case "$line" in
      "held $1 "*) return 0 ;;
      exited*) exits=$((exits + 1)) ;;
      *) fail "holder $1 queued first, but got '$line' before it held a slot" ;;
    esac
  done
}
wait_line() {
  while read -t 60 -r line <&"$1"; do
    case "$line" in
      waiting*) return 0 ;;
    esac
  done
  fail "$2"
}

hold 1 "$work/err.1"
hold 2 "$work/err.2"
next_held "no holder reported holding a slot in 60 s"
first="$line"
next_held "only one holder reported holding a slot in 60 s"
second="$line"
for line in "$first" "$second"; do
  case "$line" in
    "held "*) ;;
    *) fail "a holder reported '$line' before it held a slot" ;;
  esac
done
! grep -h '^waiting' "$work/err.1" "$work/err.2" || fail "a holder waited for a slot while one was free"
held="$({ cat "$lock.1" "$lock.2" 2>/dev/null || true; } | sort | tr '\n' ' ')"
[ "$held" = "$(printf '%s\n' "${first##* }" "${second##* }" | sort | tr '\n' ' ')" ] ||
  fail "two holders did not hold both slots at once: slots hold '$held', holders report '$first' and '$second'"

hold 3 "$work/wait.3"
pid_1="$(cat "$lock.1")"
pid_2="$(cat "$lock.2")"
seen_1=""
seen_2=""
waits=""
deadline=$((SECONDS + 60))
while [ -z "$seen_1" ] || [ -z "$seen_2" ]; do
  left=$((deadline - SECONDS))
  if [ "$left" -le 0 ] || ! read -t "$left" -r line <&6; then
    [ -n "$waits" ] || fail "third holder printed no wait line in 60 s; did it run?"
    fail "third holder: no wait line for each slot in 60 s; slots are held by $pid_1 and $pid_2, its wait lines were:$waits"
  fi
  case "$line" in
    "waiting for $lock.1 held by pid $pid_1 ("*")") seen_1=1 ;;
    "waiting for $lock.2 held by pid $pid_2 ("*")") seen_2=1 ;;
  esac
  case "$line" in
    waiting*) waits="$waits '$line'" ;;
  esac
done
[ ! -e "$work/out.3" ] || fail "third holder ran while both slots were held"

"${locked[@]}" true >/dev/null 2>"$work/dead.err" &
dead=$!
holders+=("$dead")
wait_line 8 "the waiter to be killed printed no wait line in 60 s"
{
  kill -9 "$dead"
  wait "$dead" || true
} 2>/dev/null

printf 'go\n' 1<>"$work/go.1"
next_held "the first holder did not exit in 60 s after release"
[ "$line" = "exited 1" ] || fail "expected the first holder to exit, got '$line'"
exits=1
hold 4 /dev/null
await_held 3 "third holder, first in line, did not take the freed slot in 60 s"
[ ! -e "$work/out.4" ] || fail "fourth holder took a slot while the third was ahead of it"
printf 'go\n' 1<>"$work/go.2"
await_held 4 "fourth holder did not take the freed slot in 60 s; does the killed waiter's ticket still block the queue?"

printf 'go\n' 1<>"$work/go.3"
printf 'go\n' 1<>"$work/go.4"
while [ "$exits" -lt 4 ]; do
  next_held "a holder did not exit in 60 s after release"
  case "$line" in
    exited*) exits=$((exits + 1)) ;;
    *) fail "a holder reported '$line' after release" ;;
  esac
done
wait "${waited[@]}"
holders=()
rm -f "$work"/pid.*
[ ! -e "$lock.1" ] && [ ! -e "$lock.2" ] || fail "a lock remained after release"

echo "explore-lock: a waiter gets a slot from holders that keep retaking theirs, two slots held at once, waiters take freed slots in ticket order, a killed waiter is skipped, stale-pid recovery ok"
