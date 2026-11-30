#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <command> [args...]" >&2
  exit 2
fi

tmp_root="${TMPDIR:-/tmp}"
base="${TELAR_EXPLORE_LOCK:-${tmp_root%/}/telar-explore.lock}"
slots="${TELAR_EXPLORE_SLOTS:-2}"
if ! [[ "$slots" =~ ^[1-9][0-9]*$ ]]; then
  echo "TELAR_EXPLORE_SLOTS must be a positive integer, got '$slots'" >&2
  exit 2
fi
lock=""

queue="$base.queue"
ticket=""

release() {
  if [ -n "$ticket" ]; then
    rm -f "$ticket"
    ticket=""
  fi
  if [ -n "$lock" ]; then
    local held_lock="$lock"
    lock=""
    if [ ! -e "$held_lock/pid" ] || [ "$(cat "$held_lock/pid" 2>/dev/null || true)" = "$$" ]; then
      rm -f "$held_lock/pid" "$held_lock/pid.$$"
      rmdir "$held_lock" 2>/dev/null || true
    fi
  fi
}

trap release EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

clear_slot() {
  rm -f "$1/pid"
  rmdir "$1" 2>/dev/null || true
}

missing=()
live_pid=""
cleared=0
check_slot() {
  local i="$1" slot="$base.$1" pid
  live_pid=""
  [ -d "$slot" ] || return 0
  pid="$(cat "$slot/pid" 2>/dev/null || true)"
  if [[ "$pid" =~ ^[0-9]+$ ]]; then
    missing[i]=0
    if kill -0 "$pid" 2>/dev/null; then
      live_pid="$pid"
    elif [ "$(cat "$slot/pid" 2>/dev/null || true)" = "$pid" ]; then
      clear_slot "$slot"
      cleared=1
    fi
  else
    missing[i]=$((${missing[i]:-0} + 1))
    if [ "${missing[i]}" -ge 3 ]; then
      clear_slot "$slot"
      missing[i]=0
      cleared=1
    fi
  fi
}

tickets() {
  { ls "$queue" 2>/dev/null || true; } | { grep -E '^[0-9]+$' || true; } | sort -n
}

take_ticket() {
  local n
  mkdir -p "$queue"
  printf '%s\n' "$$" >"$queue/pid.$$"
  n="$(tickets | tail -n 1)"
  n=$((${n:-0} + 1))
  until ln "$queue/pid.$$" "$queue/$n" 2>/dev/null; do
    n=$((n + 1))
  done
  rm -f "$queue/pid.$$"
  ticket="$queue/$n"
}

ahead=0
count_ahead() {
  local t pid
  ahead=0
  for t in $(tickets); do
    [ "$queue/$t" != "$ticket" ] || return 0
    pid="$(cat "$queue/$t" 2>/dev/null || true)"
    [ -n "$pid" ] || continue
    if kill -0 "$pid" 2>/dev/null; then
      ahead=$((ahead + 1))
    else
      rm -f "$queue/$t"
      cleared=1
    fi
  done
}

take_ticket
announced=""
while [ -z "$lock" ]; do
  cleared=0
  holders=""
  waiting=""
  free=0
  for i in $(seq 1 "$slots"); do
    check_slot "$i"
    if [ -n "$live_pid" ]; then
      cmd="$(ps -o comm= -p "$live_pid" 2>/dev/null | sed 's/^[[:space:]]*//;s/[[:space:]]*$//' || true)"
      holders="$holders $i:$live_pid"
      waiting="${waiting}waiting for $base.$i held by pid $live_pid (${cmd:-unknown})"$'\n'
    elif [ ! -d "$base.$i" ]; then
      free=$((free + 1))
    fi
  done
  count_ahead
  if [ "$ahead" -lt "$free" ]; then
    for i in $(seq 1 "$slots"); do
      if mkdir "$base.$i" 2>/dev/null; then
        lock="$base.$i"
        break
      fi
    done
  fi
  [ -z "$lock" ] || break
  if [ -n "$holders" ] && [ "$holders" != "$announced" ]; then
    printf '%s' "$waiting" >&2
    announced="$holders"
  fi
  [ "$cleared" -eq 1 ] || sleep 1
done
rm -f "$ticket"
ticket=""

printf '%s\n' "$$" >"$lock/pid.$$"
mv -f "$lock/pid.$$" "$lock/pid"

"$@"
