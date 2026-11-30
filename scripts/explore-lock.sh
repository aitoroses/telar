#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <command> [args...]" >&2
  exit 2
fi

tmp_root="${TMPDIR:-/tmp}"
lock="${TELAR_EXPLORE_LOCK:-${tmp_root%/}/telar-explore.lock}"
held=0

release() {
  if [ "$held" -eq 1 ]; then
    held=0
    if [ ! -e "$lock/pid" ] || [ "$(cat "$lock/pid" 2>/dev/null || true)" = "$$" ]; then
      rm -f "$lock/pid" "$lock/pid.$$"
      rmdir "$lock" 2>/dev/null || true
    fi
  fi
}

trap release EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

announced_pid=""
missing_polls=0
while ! mkdir "$lock" 2>/dev/null; do
  pid="$(cat "$lock/pid" 2>/dev/null || true)"
  if [[ "$pid" =~ ^[0-9]+$ ]]; then
    missing_polls=0
    if kill -0 "$pid" 2>/dev/null; then
      if [ "$pid" != "$announced_pid" ]; then
        cmd="$(ps -o comm= -p "$pid" 2>/dev/null | sed 's/^[[:space:]]*//;s/[[:space:]]*$//' || true)"
        echo "waiting for $lock held by pid $pid (${cmd:-unknown})" >&2
        announced_pid="$pid"
      fi
      sleep 1
    else
      if [ "$(cat "$lock/pid" 2>/dev/null || true)" = "$pid" ]; then
        rm -f "$lock/pid"
        rmdir "$lock" 2>/dev/null || true
      fi
    fi
  else
    missing_polls=$((missing_polls + 1))
    if [ "$missing_polls" -ge 3 ]; then
      rm -f "$lock/pid"
      rmdir "$lock" 2>/dev/null || true
      missing_polls=0
    else
      sleep 1
    fi
  fi
done

held=1
printf '%s\n' "$$" >"$lock/pid.$$"
mv -f "$lock/pid.$$" "$lock/pid"

"$@"
