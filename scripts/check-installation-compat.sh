#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 <telar-bin> (--github <owner/repo> | <installation-source>)" >&2
  exit 2
}

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
  usage
fi

bin_arg="$1"
if [[ "$bin_arg" == */* ]]; then
  bin_dir="$(dirname "$bin_arg")"
  if [ ! -d "$bin_dir" ]; then
    echo "check-installation-compat: missing binary directory: $bin_arg" >&2
    exit 2
  fi
  bin="$(cd "$bin_dir" && pwd)/$(basename "$bin_arg")"
else
  bin="$(command -v "$bin_arg" || true)"
fi
if [ -z "$bin" ] || [ ! -x "$bin" ]; then
  echo "check-installation-compat: binary not executable: $bin_arg" >&2
  exit 2
fi

if [ "$2" = "--github" ]; then
  if [ "$#" -ne 3 ] || [ -z "$3" ]; then
    usage
  fi
  repo="$3"
  tag="$(gh release view --repo "$repo" --json tagName --jq .tagName)"
  if [ -z "$tag" ]; then
    echo "check-installation-compat: could not resolve latest release tag for $repo" >&2
    exit 1
  fi
  source="github:${repo}@${tag}"
else
  if [ "$#" -ne 2 ] || [ -z "$2" ]; then
    usage
  fi
  source="$2"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/cfg" "$work/home" "$work/xdg-config" "$work/xdg-state" "$work/xdg-data" "$work/xdg-cache"

source_label="$source"
if [[ "$source" != github:* ]]; then
  if [ ! -f "$source" ]; then
    echo "check-installation-compat: installation file not found: $source" >&2
    exit 1
  fi
  src_dir="$(cd "$(dirname "$source")" && pwd)"
  src_base="$(basename "$source")"
  cp "$src_dir/$src_base" "$work/cfg/$src_base"
  case "$src_base" in
    *.mjs)
      decl="${src_base%.mjs}.d.mts"
      if [ -f "$src_dir/$decl" ]; then
        cp "$src_dir/$decl" "$work/cfg/$decl"
      fi
      ;;
    *.js)
      decl="${src_base%.js}.d.ts"
      if [ -f "$src_dir/$decl" ]; then
        cp "$src_dir/$decl" "$work/cfg/$decl"
      fi
      ;;
  esac
  source="./$src_base"
fi

run_telar() {
  (
    cd "$work/cfg"
    env -u TELAR_SEAT -u TELAR_INSTANCE \
      HOME="$work/home" \
      XDG_CONFIG_HOME="$work/xdg-config" \
      XDG_STATE_HOME="$work/xdg-state" \
      XDG_DATA_HOME="$work/xdg-data" \
      XDG_CACHE_HOME="$work/xdg-cache" \
      "$bin" "$@"
  )
}

fail_compat() {
  local step="$1" status="$2"
  echo "check-installation-compat: $source_label failed during telar $step against built telar." >&2
  echo "fix: keep it deprecated until guild moves to its replacement (mark any export or API the installation uses @deprecated, then remove it in a later major release)." >&2
  exit "$status"
}

status=0
run_telar init "$source" || status=$?
if [ "$status" -ne 0 ]; then
  fail_compat init "$status"
fi
run_telar check || status=$?
if [ "$status" -ne 0 ]; then
  fail_compat check "$status"
fi
