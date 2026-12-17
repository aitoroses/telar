#!/usr/bin/env bash
set -euo pipefail

check_notice() {
  local prefix="[notice] Optimization required. "
  if [[ ${GITHUB_ACTIONS:-} == true ]]; then prefix="::notice title=Optimization required::"; fi
  printf '%s%s reached 60s while running %s. Every edit waits for this check. Run just test --plan and time %s. Trace repeated setup and waits. Keep coverage and compare the same scope before and after. See docs/guides/diagnose-a-slow-check.md.\n' "$prefix" "$1" "$2" "$2" >&2
}

monitor_check() {
  local scope=$1 active='' next remaining status
  SECONDS=0
  while ((SECONDS < 60)); do
    remaining=$((60 - SECONDS))
    if ((remaining <= 0)); then break; fi
    if IFS= read -r -t "$remaining" next; then
      active=$next
    else
      status=$?
      if ((status <= 128 && SECONDS < 60)); then return 0; fi
      break
    fi
  done
  check_notice "$scope" "${active:-$scope}"
  cat >/dev/null
}

run_step() {
  local before=$SECONDS code=0
  printf 'just %s\n' "$*"
  just "$@" 1>&3 3>&- || code=$?
  printf '[check] just %s took %ss\n' "$*" "$((SECONDS - before))" >&2
  return "$code"
}

run_steps() {
  local step code=0 before=$SECONDS
  if [[ $1 == --local ]]; then
    shift
    for step in "$@"; do
      run_step "$step" || { code=$?; break; }
    done
    printf '[check] just check took %ss\n' "$((SECONDS - before))" >&2
  else
    run_step "$@" || code=$?
  fi
  return "$code"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  scope="just $*"
  if [[ $1 == --local ]]; then scope="just check"; fi
  { run_steps "$@" | monitor_check "$scope"; } 3>&1
fi
