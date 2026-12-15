#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

all=0
plan_only=0
for arg in "$@"; do
  case "$arg" in
    --all) all=1 ;;
    --plan) plan_only=1 ;;
    *)
      echo "usage: just test [--all] [--plan]" >&2
      exit 2
      ;;
  esac
done

metadata=""
load_metadata() {
  if [ -z "$metadata" ]; then
    metadata="$(cargo metadata --locked --format-version 1 --no-deps)"
  fi
}

changed_files() {
  if [ -n "${TELAR_TEST_CHANGED+set}" ]; then
    printf '%s\n' "$TELAR_TEST_CHANGED"
    return
  fi
  local main="${TELAR_MAIN:-origin/main}" base
  if ! base="$(git merge-base HEAD "$main" 2>/dev/null)"; then
    echo "test: no merge base with $main; running everything" >&2
    echo "."
    return
  fi
  { git diff --no-renames --name-only "$base"; git ls-files --others --exclude-standard; } | sort -u
}

plan_scripts() {
  local files="$1" out=() f
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    case "$f" in
      scripts/explore-lock.sh|scripts/explore-lock-test.sh)
        out+=(scripts/explore-lock-test.sh) ;;
      scripts/test.sh|scripts/test-inputs.sh|scripts/test-plan-test.sh|scripts/check-cargo-output.sh)
        out+=(scripts/test-plan-test.sh) ;;
      scripts/ci-lint.sh|scripts/ci-lint-test.sh|release-please-config.json)
        out+=(scripts/ci-lint-test.sh) ;;
      scripts/release-cut-test.sh)
        out+=(scripts/release-cut-test.sh) ;;
      .github/workflows/ci.yml)
        out+=(scripts/ci-lint-test.sh scripts/release-cut-test.sh scripts/check-installation-compat-test.sh) ;;
      .github/workflows/release*.yml)
        out+=(scripts/ci-lint-test.sh scripts/release-cut-test.sh) ;;
      .github/workflows/*)
        out+=(scripts/ci-lint-test.sh) ;;
      scripts/check-installation-compat.sh|scripts/check-installation-compat-test.sh)
        out+=(scripts/check-installation-compat-test.sh) ;;
      justfile|.)
        out=(
          scripts/explore-lock-test.sh
          scripts/test-plan-test.sh
          scripts/release-cut-test.sh
          scripts/ci-lint-test.sh
          scripts/check-installation-compat-test.sh
        ) ;;
    esac
  done <<<"$files"
  if [ "${#out[@]}" -gt 0 ]; then
    printf '%s\n' "${out[@]}" | LC_ALL=C sort -u
  fi
}

is_script_only_file() {
  case "$1" in
    scripts/ci-lint.sh|scripts/ci-lint-test.sh|scripts/release-cut-test.sh|scripts/check-installation-compat.sh|scripts/check-installation-compat-test.sh|scripts/explore-lock-test.sh|scripts/test-plan-test.sh|.github/workflows/*|release-please-config.json)
      return 0 ;;
    *)
      return 1 ;;
  esac
}

plan() {
  local files="$1" rust_files="" f
  if [ -z "$files" ]; then
    echo none
    return
  fi
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    if [ "$f" = rules/file-size-baseline.json ]; then
      f=crates/telar-source-check/
    fi
    if ! is_script_only_file "$f"; then
      rust_files="${rust_files:+${rust_files}$'\n'}${f}"
    fi
  done <<<"$files"
  if [ -z "$rust_files" ]; then
    local scripts
    scripts="$(plan_scripts "$files" | paste -sd' ' -)"
    echo "scripts ${scripts}"
    return
  fi
  load_metadata
  jq -r --arg files "$rust_files" '
    .workspace_root as $root
    | [.packages[] | {name, dir: (.manifest_path | ltrimstr($root + "/") | rtrimstr("/Cargo.toml")), deps: [.dependencies[] | select(.path != null) | .name]}] as $pkgs
    | [$files | split("\n")[] | . as $f | ([$pkgs[] | select(.dir as $d | $f | startswith($d + "/")) | .name] | first) // "ALL"] as $seeds
    | if any($seeds[]; . == "ALL") then "all"
      else
        def grow($set): ([$pkgs[] | select(any(.deps[]; . as $d | $set | index($d))) | .name] + $set | unique) as $next
          | if $next == $set then $set else grow($next) end;
        "affected " + (grow($seeds | unique) | join(" "))
      end' <<<"$metadata"
}

run_scripts_parallel() {
  local scripts=("$@")
  [ "${#scripts[@]}" -gt 0 ] || return 0
  local tmp pids=() s i=0 failed=0
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN
  for s in "${scripts[@]}"; do
    i=$((i + 1))
    "$s" >"$tmp/$i.out" 2>"$tmp/$i.err" &
    pids+=("$!:$i:$s")
  done
  for entry in "${pids[@]}"; do
    local pid="${entry%%:*}" rest="${entry#*:}"
    local idx="${rest%%:*}" name="${rest#*:}"
    if ! wait "$pid"; then
      echo "test: $name failed:" >&2
      cat "$tmp/$idx.out" >&2
      cat "$tmp/$idx.err" >&2
      failed=1
    else
      cat "$tmp/$idx.out"
    fi
  done
  return "$failed"
}

files="$(changed_files | sed '/^$/d')"
if [ "$all" -eq 1 ]; then
  selected=all
  selected_scripts=(
    scripts/explore-lock-test.sh
    scripts/test-plan-test.sh
    scripts/release-cut-test.sh
    scripts/ci-lint-test.sh
    scripts/check-installation-compat-test.sh
  )
else
  inputs="$(scripts/test-inputs.sh <<<"$files")"
  if [ -n "$files" ] && [ -z "$inputs" ]; then
    selected=docs
  else
    selected="$(plan "$inputs")"
  fi
  selected_scripts=()
  while IFS= read -r s; do
    [ -n "$s" ] && selected_scripts+=("$s")
  done < <(plan_scripts "$inputs")
fi

if [ "$plan_only" -eq 1 ]; then
  echo "$selected"
  exit 0
fi

case "$selected" in
  docs)
    echo "test: documentation only; just hygiene checks documentation"
    exit 0
    ;;
  none)
    echo "test: nothing changed against ${TELAR_MAIN:-origin/main}; just test --all runs everything"
    exit 0
    ;;
  scripts\ *)
    echo "test: ${selected}"
    run_scripts_parallel "${selected_scripts[@]}"
    exit 0
    ;;
  all) packages="" ;;
  affected\ *) packages="${selected#affected }" ;;
esac
echo "test: ${selected}"

if [ "${#selected_scripts[@]}" -gt 0 ]; then
  run_scripts_parallel "${selected_scripts[@]}"
fi

filter=()
if [ -n "$packages" ]; then
  expr=""
  for pkg in $packages; do
    expr="${expr:+$expr | }package($pkg)"
  done
  filter=(-E "$expr")
fi

if [ -n "${TELAR_SEAT:-}" ]; then scripts/check-cargo-output.sh 'just test' >/dev/null; fi
test_cache="$(mktemp -d)"
cleanup_dirs=("$test_cache")
cleanup() {
  rm -rf "${cleanup_dirs[@]}"
}
trap cleanup EXIT
export TELAR_TEST_CACHE_DIR="$test_cache"

lock=()
if [ -z "$packages" ] || [[ " $packages " == *" telar-core "* ]]; then
  lock=(scripts/explore-lock.sh)
fi
${lock[@]+"${lock[@]}"} cargo nextest run --workspace --locked --no-fail-fast ${filter[@]+"${filter[@]}"}

if [ -z "$packages" ] || [[ " $packages " == *" telar-cli "* ]]; then
  load_metadata
  TELAR="$(jq -r .target_directory <<<"$metadata")/debug/telar"
  export TELAR
  tmp="$(mktemp -d)"
  cleanup_dirs+=("$tmp")
  pnpm --dir packages/telar test >"$tmp/ts.out" 2>"$tmp/ts.err" &
  ts_pid=$!
  (
    examples/score/check.sh
    scripts/outside.sh
  ) >"$tmp/cli.out" 2>"$tmp/cli.err" &
  cli_pid=$!
  failed=0
  if ! wait "$ts_pid"; then
    cat "$tmp/ts.out" >&2
    cat "$tmp/ts.err" >&2
    failed=1
  else
    cat "$tmp/ts.out"
  fi
  if ! wait "$cli_pid"; then
    cat "$tmp/cli.out" >&2
    cat "$tmp/cli.err" >&2
    failed=1
  else
    cat "$tmp/cli.out"
  fi
  exit "$failed"
fi
