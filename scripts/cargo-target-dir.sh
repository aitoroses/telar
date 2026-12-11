#!/usr/bin/env bash
set -euo pipefail

if [ "${1:-}" = "--run" ]; then
  shift
  CARGO_TARGET_DIR="$("$0")"
  export CARGO_TARGET_DIR
  if [ "${TELAR_CARGO_LOCK_HELD:-0}" = "1" ]; then
    exec "$@"
  fi
  mkdir -p "$CARGO_TARGET_DIR"
  orig_lock="${TELAR_EXPLORE_LOCK-}"
  orig_lock_set="${TELAR_EXPLORE_LOCK+1}"
  orig_slots="${TELAR_EXPLORE_SLOTS-}"
  orig_slots_set="${TELAR_EXPLORE_SLOTS+1}"
  exec env \
    TELAR_EXPLORE_LOCK="$CARGO_TARGET_DIR/.telar-build.lock" \
    TELAR_EXPLORE_SLOTS=1 \
    TELAR_CARGO_ORIG_LOCK="$orig_lock" \
    TELAR_CARGO_ORIG_LOCK_SET="$orig_lock_set" \
    TELAR_CARGO_ORIG_SLOTS="$orig_slots" \
    TELAR_CARGO_ORIG_SLOTS_SET="$orig_slots_set" \
    "$(dirname "$0")/explore-lock.sh" "$0" --locked "$@"
fi

if [ "${1:-}" = "--locked" ]; then
  shift
  if [ "${TELAR_CARGO_ORIG_LOCK_SET:-}" = "1" ]; then
    export TELAR_EXPLORE_LOCK="${TELAR_CARGO_ORIG_LOCK:-}"
  else
    unset TELAR_EXPLORE_LOCK
  fi
  if [ "${TELAR_CARGO_ORIG_SLOTS_SET:-}" = "1" ]; then
    export TELAR_EXPLORE_SLOTS="${TELAR_CARGO_ORIG_SLOTS:-}"
  else
    unset TELAR_EXPLORE_SLOTS
  fi
  unset TELAR_CARGO_ORIG_LOCK TELAR_CARGO_ORIG_LOCK_SET TELAR_CARGO_ORIG_SLOTS TELAR_CARGO_ORIG_SLOTS_SET
  export TELAR_CARGO_LOCK_HELD=1
  checkout="$(pwd -P)"
  stamp="$CARGO_TARGET_DIR/.telar-last-checkout"
  prev=""
  if [ -f "$stamp" ]; then
    prev="$(cat "$stamp" 2>/dev/null || true)"
  fi
  if [ "$prev" != "$checkout" ]; then
    if command -v cargo >/dev/null 2>&1 && command -v jq >/dev/null 2>&1; then
      pkgs="$(cargo metadata --no-deps --format-version 1 2>/dev/null | jq -r '.packages[].name' 2>/dev/null || true)"
      if [ -n "$pkgs" ]; then
        clean_args=()
        for pkg in $pkgs; do
          clean_args+=(-p "$pkg")
        done
        cargo clean --quiet "${clean_args[@]}" 2>/dev/null || true
      fi
    fi
    printf '%s\n' "$checkout" >"$stamp"
  fi
  exec "$@"
fi

if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  printf '%s\n' "$CARGO_TARGET_DIR"
  exit 0
fi

has_target_dir_config() {
  local dir="$PWD" cfg
  while :; do
    for cfg in "$dir/.cargo/config.toml" "$dir/.cargo/config"; do
      if [ -f "$cfg" ] && grep -Eq '^[[:space:]]*(build\.)?target-dir[[:space:]]*=' "$cfg"; then
        return 0
      fi
    done
    if [ "$dir" = "/" ] || [ -z "$dir" ]; then
      break
    fi
    dir="$(dirname "$dir")"
  done
  local cargo_home="${CARGO_HOME:-${HOME:-}/.cargo}"
  if [ -n "$cargo_home" ] && [ "$cargo_home" != "/.cargo" ]; then
    for cfg in "$cargo_home/config.toml" "$cargo_home/config"; do
      if [ -f "$cfg" ] && grep -Eq '^[[:space:]]*(build\.)?target-dir[[:space:]]*=' "$cfg"; then
        return 0
      fi
    done
  fi
  return 1
}

if has_target_dir_config && command -v cargo >/dev/null 2>&1 && command -v jq >/dev/null 2>&1; then
  meta="$(env -u CARGO_TARGET_DIR cargo metadata --no-deps --format-version 1 2>/dev/null || true)"
  if [ -n "$meta" ]; then
    ws_root="$(jq -r '.workspace_root // empty' <<<"$meta")"
    target_dir="$(jq -r '.target_directory // empty' <<<"$meta")"
    if [ -n "$target_dir" ] && [ "$target_dir" != "$ws_root/target" ]; then
      printf '%s\n' "$target_dir"
      exit 0
    fi
  fi
fi

common_rel="$(git rev-parse --git-common-dir 2>/dev/null || true)"
if [ -n "$common_rel" ] && [ -d "$common_rel" ]; then
  common="$(cd "$common_rel" && pwd -P)"
  if command -v sha256sum >/dev/null 2>&1; then
    hash="$(printf '%s' "$common" | sha256sum | awk '{print substr($1, 1, 16)}')"
  else
    hash="$(printf '%s' "$common" | shasum -a 256 | awk '{print substr($1, 1, 16)}')"
  fi
  if [ -n "${XDG_CACHE_HOME:-}" ]; then
    cache_root="$XDG_CACHE_HOME"
  elif [ -n "${HOME:-}" ]; then
    cache_root="$HOME/.cache"
  else
    printf '%s/target\n' "$PWD"
    exit 0
  fi
  printf '%s/telar-cargo-target/%s\n' "$cache_root" "$hash"
  exit 0
fi

printf '%s/target\n' "$PWD"
