#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 <telar-bin> (--github <owner/repo> | <installation-source>) [--repo-dir <dir>]" >&2
  exit 2
}

if [ "$#" -lt 2 ]; then
  usage
fi

bin_arg="$1"
shift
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

repo=""
tag=""
repo_dir=""
if [ "$1" = "--github" ]; then
  if [ "$#" -lt 2 ] || [ -z "$2" ]; then
    usage
  fi
  repo="$2"
  shift 2
  tag="$(gh release view --repo "$repo" --json tagName --jq .tagName)"
  if [ -z "$tag" ]; then
    echo "check-installation-compat: could not resolve latest release tag for $repo" >&2
    exit 1
  fi
  source="github:${repo}@${tag}"
else
  if [ -z "$1" ]; then
    usage
  fi
  source="$1"
  shift
fi

if [ "$#" -gt 0 ]; then
  if [ "$#" -eq 2 ] && [ "$1" = "--repo-dir" ] && [ -n "$2" ]; then
    repo_dir="$2"
    shift 2
  else
    usage
  fi
fi

if [ -n "$repo_dir" ] && [ ! -d "$repo_dir" ]; then
  echo "check-installation-compat: repo directory not found: $repo_dir" >&2
  exit 2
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

scrub_github_env=(
  -u GH_TOKEN
  -u GITHUB_TOKEN
  -u GH_ENTERPRISE_TOKEN
  -u GITHUB_ENTERPRISE_TOKEN
  -u ACTIONS_RUNTIME_TOKEN
  -u ACTIONS_ID_TOKEN_REQUEST_TOKEN
  GH_CONFIG_DIR="$work/xdg-config/gh"
)

run_telar() {
  local extra_env=()
  if [ "${1:-}" != "init" ] || [[ "${2:-}" != github:* ]]; then
    extra_env=("${scrub_github_env[@]}")
  fi
  (
    cd "$work/cfg"
    env -u TELAR_SEAT -u TELAR_INSTANCE \
      ${extra_env[@]+"${extra_env[@]}"} \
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

if [ -z "$repo" ] && [ -z "$repo_dir" ]; then
  exit 0
fi

mkdir -p "$work/repo"
if [ -n "$repo_dir" ]; then
  cp -R "$repo_dir/." "$work/repo/"
else
  tarball_log="$work/tarball.log"
  tarball_status=0
  (gh api "repos/${repo}/tarball/${tag}" | tar -xz --strip-components=1 -C "$work/repo") 2>"$tarball_log" || tarball_status=$?
  if [ "$tarball_status" -ne 0 ]; then
    cat "$tarball_log" >&2
    echo "check-installation-compat: could not extract release tarball for $source_label" >&2
    exit "$tarball_status"
  fi
fi
unset GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN ACTIONS_RUNTIME_TOKEN ACTIONS_ID_TOKEN_REQUEST_TOKEN
if [ ! -e "$work/repo/.git" ]; then
  env -u GIT_DIR -u GIT_WORK_TREE "${scrub_github_env[@]}" git -c init.defaultBranch=main init -q "$work/repo"
fi

if [ -f "$work/repo/package.json" ] && [ -f "$work/repo/pnpm-lock.yaml" ] && [ ! -d "$work/repo/node_modules" ]; then
  install_log="$work/install.log"
  install_status=0
  (cd "$work/repo" && env "${scrub_github_env[@]}" pnpm install --frozen-lockfile) >"$install_log" 2>&1 || install_status=$?
  if [ "$install_status" -ne 0 ]; then
    cat "$install_log" >&2
    fail_compat test "$install_status"
  fi
fi

has_vitest=false
for cfg in "$work/repo"/vitest.config.*; do
  if [ -f "$cfg" ]; then
    has_vitest=true
    break
  fi
done
if [ "$has_vitest" = false ] && [ -f "$work/repo/package.json" ]; then
  if node -e 'const p = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")); process.exit((p.dependencies?.vitest || p.devDependencies?.vitest) ? 0 : 1);' "$work/repo/package.json" 2>/dev/null; then
    has_vitest=true
  fi
fi

has_pkg_test=false
if [ "$has_vitest" = false ] && [ -f "$work/repo/package.json" ]; then
  if node -e 'const p = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")); process.exit(typeof p.scripts?.test === "string" && p.scripts.test.length > 0 ? 0 : 1);' "$work/repo/package.json" 2>/dev/null; then
    has_pkg_test=true
  fi
fi

track_a_pid=""
track_b_pid=""
track_a_log="$work/track-a.log"
track_b_log="$work/track-b.log"

if [ "$has_vitest" = true ]; then
  (
    cd "$work/repo"
    env -u CI -u TELAR_SEAT -u TELAR_INSTANCE "${scrub_github_env[@]}" TELAR_BIN="$bin" pnpm exec vitest run
  ) >"$track_a_log" 2>&1 &
  track_a_pid=$!
elif [ "$has_pkg_test" = true ]; then
  (
    cd "$work/repo"
    env -u CI -u TELAR_SEAT -u TELAR_INSTANCE "${scrub_github_env[@]}" TELAR_BIN="$bin" pnpm test
  ) >"$track_a_log" 2>&1 &
  track_a_pid=$!
fi

if [ -f "$work/repo/installation/telar.config.ts" ] || [ -f "$work/repo/installation/installation.mjs" ]; then
  (
    cd "$work/repo/installation"
    env -u CI -u TELAR_SEAT -u TELAR_INSTANCE \
      "${scrub_github_env[@]}" \
      HOME="$work/home" \
      XDG_CONFIG_HOME="$work/xdg-config" \
      XDG_STATE_HOME="$work/xdg-state" \
      XDG_DATA_HOME="$work/xdg-data" \
      XDG_CACHE_HOME="$work/xdg-cache" \
      TELAR_BIN="$bin" \
      "$bin" test
  ) >"$track_b_log" 2>&1 &
  track_b_pid=$!
fi

if [ -z "$track_a_pid" ] && [ -z "$track_b_pid" ]; then
  echo "check-installation-compat: $source_label has no runnable test suite" >&2
  exit 1
fi

track_a_status=0
if [ -n "$track_a_pid" ]; then
  wait "$track_a_pid" || track_a_status=$?
fi
track_b_status=0
if [ -n "$track_b_pid" ]; then
  wait "$track_b_pid" || track_b_status=$?
fi

test_status=0
if [ "$track_a_status" -ne 0 ]; then
  cat "$track_a_log" >&2
  test_status="$track_a_status"
fi
if [ "$track_b_status" -ne 0 ]; then
  cat "$track_b_log" >&2
  if [ "$test_status" -eq 0 ]; then
    test_status="$track_b_status"
  fi
fi
if [ "$test_status" -ne 0 ]; then
  fail_compat test "$test_status"
fi
