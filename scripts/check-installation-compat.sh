#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 <telar-bin> (--github <owner/repo> | <installation-source>) [--repo-dir <dir>] [--test-path <path>]... [--step-timeout <secs>]" >&2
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
source=""
test_paths=()
step_timeout=180
if [ "$1" = "--github" ]; then
  if [ "$#" -lt 2 ] || [ -z "$2" ]; then
    usage
  fi
  repo="$2"
  shift 2
else
  if [ -z "$1" ]; then
    usage
  fi
  source="$1"
  shift
fi

while [ "$#" -gt 0 ]; do
  case "$1" in
    --repo-dir)
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        usage
      fi
      repo_dir="$2"
      shift 2
      ;;
    --test-path)
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        usage
      fi
      test_paths+=("$2")
      shift 2
      ;;
    --step-timeout)
      if [ "$#" -lt 2 ] || ! [[ "$2" =~ ^[1-9][0-9]*$ ]]; then
        usage
      fi
      step_timeout="$2"
      shift 2
      ;;
    *)
      usage
      ;;
  esac
done

if [ -n "$repo_dir" ] && [ ! -d "$repo_dir" ]; then
  echo "check-installation-compat: repo directory not found: $repo_dir" >&2
  exit 2
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/cfg" "$work/home" "$work/xdg-config" "$work/xdg-state" "$work/xdg-data" "$work/xdg-cache"

has_gnu_timeout=false
if command -v timeout >/dev/null 2>&1 && timeout --kill-after=1s 1 true >/dev/null 2>&1; then
  has_gnu_timeout=true
fi

source_label="$source"
if [ -n "$repo" ]; then
  source_label="github:${repo}"
fi

report_timeout() {
  local step="$1" secs="$2" log="$3"
  if [ -s "$log" ]; then
    cat "$log" >&2
  fi
  local msg="check-installation-compat: timed out after ${secs}s during slow step \"${step}\" for ${source_label}"
  echo "$msg" >&2
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    echo "$msg" >>"$GITHUB_STEP_SUMMARY"
  fi
}

run_bounded() {
  local step="$1" secs="$2" log="$3"
  shift 3
  local rc=0
  if [ "$has_gnu_timeout" = true ]; then
    timeout --kill-after=5s "$secs" "$@" >"$log" 2>&1 || rc=$?
  else
    local marker="${log}.timeout"
    rm -f "$marker"
    if command -v perl >/dev/null 2>&1; then
      perl -e 'setpgrp(0, 0); exec { $ARGV[0] } @ARGV or exit 127' -- "$@" >"$log" 2>&1 &
    else
      "$@" >"$log" 2>&1 &
    fi
    local cmd_pid=$!
    (
      sleep "$secs" &
      sleep_pid=$!
      trap 'kill "$sleep_pid" 2>/dev/null || true; exit 0' TERM INT
      wait "$sleep_pid" 2>/dev/null || exit 0
      : >"$marker"
      kill -TERM -"$cmd_pid" 2>/dev/null || kill -TERM "$cmd_pid" 2>/dev/null || true
      sleep 5 &
      sleep_pid=$!
      wait "$sleep_pid" 2>/dev/null || exit 0
      kill -KILL -"$cmd_pid" 2>/dev/null || kill -KILL "$cmd_pid" 2>/dev/null || true
    ) </dev/null >/dev/null 2>&1 &
    local wd_pid=$!
    wait "$cmd_pid" 2>/dev/null || rc=$?
    kill "$wd_pid" 2>/dev/null || true
    wait "$wd_pid" 2>/dev/null || true
    if [ -f "$marker" ]; then
      rc=124
    fi
  fi
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    report_timeout "$step" "$secs" "$log"
    return 124
  fi
  return "$rc"
}

if [ -n "$repo" ]; then
  tag_log="$work/release-tag.log"
  tag_err="$work/release-tag.err"
  tag_status=0
  run_bounded "release-tag" 60 "$tag_log" \
    bash -c 'gh release view --repo "$1" --json tagName --jq .tagName 2>"$2"' _ "$repo" "$tag_err" || tag_status=$?
  if [ "$tag_status" -eq 124 ]; then
    if [ -s "$tag_err" ]; then
      cat "$tag_err" >&2
    fi
    exit 1
  fi
  if [ "$tag_status" -ne 0 ]; then
    if [ -s "$tag_err" ]; then
      cat "$tag_err" >&2
    fi
    if [ -s "$tag_log" ]; then
      cat "$tag_log" >&2
    fi
    echo "check-installation-compat: could not resolve latest release tag for $repo" >&2
    exit 1
  fi
  tag="$(tr -d '\r\n' <"$tag_log")"
  if [ -z "$tag" ]; then
    echo "check-installation-compat: could not resolve latest release tag for $repo" >&2
    exit 1
  fi
  source="github:${repo}@${tag}"
  source_label="$source"
fi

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

run_telar_step() {
  local step="$1" secs="$2" log="$3"
  shift 3
  run_bounded "$step" "$secs" "$log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/cfg" \
    -u TELAR_SEAT -u TELAR_INSTANCE \
    "${scrub_github_env[@]}" \
    HOME="$work/home" \
    XDG_CONFIG_HOME="$work/xdg-config" \
    XDG_STATE_HOME="$work/xdg-state" \
    XDG_DATA_HOME="$work/xdg-data" \
    XDG_CACHE_HOME="$work/xdg-cache" \
    "$bin" "$@"
}

fail_compat() {
  local step="$1" status="$2"
  echo "check-installation-compat: $source_label failed during telar $step against built telar." >&2
  echo "fix: keep it deprecated until guild moves to its replacement (mark any export or API the installation uses @deprecated, then remove it in a later major release)." >&2
  exit "$status"
}

init_log="$work/init.log"
status=0
run_telar_step "init" 60 "$init_log" init "$source" || status=$?
if [ "$status" -eq 124 ]; then
  exit 1
elif [ "$status" -ne 0 ]; then
  cat "$init_log" >&2
  fail_compat init "$status"
elif [ -s "$init_log" ]; then
  cat "$init_log"
fi

check_log="$work/check.log"
status=0
run_telar_step "check" 60 "$check_log" check || status=$?
if [ "$status" -eq 124 ]; then
  exit 1
elif [ "$status" -ne 0 ]; then
  cat "$check_log" >&2
  fail_compat check "$status"
elif [ -s "$check_log" ]; then
  cat "$check_log"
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
  run_bounded "tarball" 60 "$tarball_log" \
    bash -c 'set -euo pipefail; gh api "repos/$1/tarball/$2" | tar -xz --strip-components=1 -C "$3"' _ "$repo" "$tag" "$work/repo" || tarball_status=$?
  if [ "$tarball_status" -eq 124 ]; then
    exit 1
  elif [ "$tarball_status" -ne 0 ]; then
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
  run_bounded "pnpm install" 90 "$install_log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/repo" \
    "${scrub_github_env[@]}" pnpm install --frozen-lockfile || install_status=$?
  if [ "$install_status" -eq 124 ]; then
    exit 1
  elif [ "$install_status" -ne 0 ]; then
    cat "$install_log" >&2
    fail_compat test "$install_status"
  fi
fi

has_test_compat=false
if [ -f "$work/repo/package.json" ]; then
  if node -e 'const p = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")); process.exit(typeof p.scripts?.["test:compat"] === "string" && p.scripts["test:compat"].length > 0 ? 0 : 1);' "$work/repo/package.json" 2>/dev/null; then
    has_test_compat=true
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

if [ "${#test_paths[@]}" -gt 0 ]; then
  run_bounded "vitest" "$step_timeout" "$track_a_log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/repo" \
    -u CI -u TELAR_SEAT -u TELAR_INSTANCE "${scrub_github_env[@]}" TELAR_BIN="$bin" \
    pnpm exec vitest run "${test_paths[@]}" &
  track_a_pid=$!
elif [ "$has_test_compat" = true ]; then
  run_bounded "test:compat" "$step_timeout" "$track_a_log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/repo" \
    -u CI -u TELAR_SEAT -u TELAR_INSTANCE "${scrub_github_env[@]}" TELAR_BIN="$bin" \
    pnpm run test:compat &
  track_a_pid=$!
elif [ "$has_vitest" = true ]; then
  run_bounded "vitest" "$step_timeout" "$track_a_log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/repo" \
    -u CI -u TELAR_SEAT -u TELAR_INSTANCE "${scrub_github_env[@]}" TELAR_BIN="$bin" \
    pnpm exec vitest run &
  track_a_pid=$!
elif [ "$has_pkg_test" = true ]; then
  run_bounded "test" "$step_timeout" "$track_a_log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/repo" \
    -u CI -u TELAR_SEAT -u TELAR_INSTANCE "${scrub_github_env[@]}" TELAR_BIN="$bin" \
    pnpm test &
  track_a_pid=$!
fi

if [ -f "$work/repo/installation/telar.config.ts" ] || [ -f "$work/repo/installation/installation.mjs" ]; then
  run_bounded "scenarios" "$step_timeout" "$track_b_log" \
    bash -c 'cd "$1" && shift && exec env "$@"' _ "$work/repo/installation" \
    -u CI -u TELAR_SEAT -u TELAR_INSTANCE \
    "${scrub_github_env[@]}" \
    HOME="$work/home" \
    XDG_CONFIG_HOME="$work/xdg-config" \
    XDG_STATE_HOME="$work/xdg-state" \
    XDG_DATA_HOME="$work/xdg-data" \
    XDG_CACHE_HOME="$work/xdg-cache" \
    TELAR_BIN="$bin" \
    "$bin" test &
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

timed_out=false
test_status=0
if [ "$track_a_status" -eq 124 ]; then
  timed_out=true
elif [ "$track_a_status" -ne 0 ]; then
  cat "$track_a_log" >&2
  test_status="$track_a_status"
fi
if [ "$track_b_status" -eq 124 ]; then
  timed_out=true
elif [ "$track_b_status" -ne 0 ]; then
  cat "$track_b_log" >&2
  if [ "$test_status" -eq 0 ]; then
    test_status="$track_b_status"
  fi
fi
if [ "$timed_out" = true ]; then
  exit 1
fi
if [ "$test_status" -ne 0 ]; then
  fail_compat test "$test_status"
fi
