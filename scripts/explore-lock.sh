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

release() {
  if [ -n "$lock" ]; then
    local held_lock="$lock" pid=""
    lock=""
    read -r pid 2>/dev/null <"$held_lock" || true
    if [ "$pid" = "$$" ]; then
      rm -f "$held_lock"
    fi
  fi
}

trap release EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

claim() {
  (set -C && printf '%s\n' "$$" >"$1") 2>/dev/null
}

clear_slot() {
  rm -f "$1" 2>/dev/null || true
}

missing=()
live_pid=""
cleared=0
check_slot() {
  local i="$1" slot="$base.$1" pid="" again=""
  live_pid=""
  [ -e "$slot" ] || return 0
  read -r pid 2>/dev/null <"$slot" || true
  if [[ "$pid" =~ ^[0-9]+$ ]]; then
    missing[i]=0
    if kill -0 "$pid" 2>/dev/null; then
      live_pid="$pid"
    elif read -r again 2>/dev/null <"$slot" && [ "$again" = "$pid" ]; then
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

announced=""
while [ -z "$lock" ]; do
  for i in $(seq 1 "$slots"); do
    if claim "$base.$i"; then
      lock="$base.$i"
      break
    fi
  done
  [ -z "$lock" ] || break
  cleared=0
  holders=""
  waiting=""
  for i in $(seq 1 "$slots"); do
    check_slot "$i"
    if [ -n "$live_pid" ]; then
      cmd="$(ps -o comm= -p "$live_pid" 2>/dev/null | sed 's/^[[:space:]]*//;s/[[:space:]]*$//' || true)"
      holders="$holders $i:$live_pid"
      waiting="${waiting}waiting for $base.$i held by pid $live_pid (${cmd:-unknown})"$'\n'
    fi
  done
  if [ -n "$holders" ] && [ "$holders" != "$announced" ]; then
    printf '%s' "$waiting" >&2
    announced="$holders"
  fi
  [ "$cleared" -eq 1 ] || sleep 1
done

"$@"
