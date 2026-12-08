#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <command> [args...]" >&2
  exit 2
fi

is_pos_int() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]]
}

check_opt_pos_int() {
  local name="$1" val="$2"
  if [ -n "$val" ] && ! is_pos_int "$val"; then
    echo "$name must be a positive integer, got '$val'" >&2
    exit 2
  fi
}

check_opt_pos_int TELAR_WORKERS "${TELAR_WORKERS:-}"
check_opt_pos_int TELAR_EXPLORE_WORKERS "${TELAR_EXPLORE_WORKERS:-}"
check_opt_pos_int TELAR_EXPLORE_SLOTS "${TELAR_EXPLORE_SLOTS:-}"

detect_cores() {
  local detected=""
  if [ -n "${TELAR_DETECTED_CORES:-}" ]; then
    detected="$TELAR_DETECTED_CORES"
  elif command -v nproc >/dev/null 2>&1; then
    detected="$(nproc 2>/dev/null || true)"
  elif command -v sysctl >/dev/null 2>&1; then
    detected="$(sysctl -n hw.ncpu 2>/dev/null || true)"
  fi
  if is_pos_int "$detected"; then
    printf '%s\n' "$detected"
  else
    printf '4\n'
  fi
}

workers=""
for candidate in \
  "${TELAR_WORKERS:-}" \
  "${TELAR_EXPLORE_WORKERS:-}" \
  "${CARGO_BUILD_JOBS:-}" \
  "${NEXTEST_TEST_THREADS:-}" \
  "${RUST_TEST_THREADS:-}"; do
  if is_pos_int "$candidate"; then
    workers="$candidate"
    break
  fi
done

if [ -z "$workers" ]; then
  cores="$(detect_cores)"
  if [ "${CI:-}" = "true" ]; then
    slots="${TELAR_EXPLORE_SLOTS:-1}"
    workers=$((cores / slots))
    if [ "$workers" -lt 1 ]; then
      workers=1
    fi
  else
    slots="${TELAR_EXPLORE_SLOTS:-2}"
    workers=$((cores / slots))
    if [ "$workers" -lt 1 ]; then
      workers=1
    fi
    if [ "$workers" -gt 4 ]; then
      workers=4
    fi
  fi
fi

export TELAR_EXPLORE_WORKERS="${TELAR_EXPLORE_WORKERS:-$workers}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$workers}"
export NEXTEST_TEST_THREADS="${NEXTEST_TEST_THREADS:-$workers}"
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-$workers}"
export RAYON_NUM_THREADS="${RAYON_NUM_THREADS:-$workers}"

exec "$@"
