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
  { git -c core.fsmonitor=false diff --no-renames --name-only "$base"; git -c core.fsmonitor=false ls-files --others --exclude-standard; } | sort -u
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

start_scripts() {
  local s
  for s in ${selected_scripts[@]+"${selected_scripts[@]}"}; do
    run_bg "$s" "$s"
  done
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
    source scripts/parallel.sh
    start_scripts
    wait_all
    exit 0
    ;;
  all) packages="" ;;
  affected\ *) packages="${selected#affected }" ;;
esac
echo "test: ${selected}"

filter=()
if [ -n "$packages" ]; then
  expr=""
  for pkg in $packages; do
    expr="${expr:+$expr | }package($pkg)"
  done
  filter=(-E "$expr")
fi

if [ -n "${TELAR_SEAT:-}" ]; then scripts/check-cargo-output.sh 'just test' >/dev/null; fi
source scripts/parallel.sh
export TELAR_TEST_CACHE_DIR="$tmp/cache"
mkdir "$TELAR_TEST_CACHE_DIR"

lock=()
if [ -z "$packages" ] || [[ " $packages " == *" telar-core "* ]]; then
  lock=(scripts/explore-lock.sh)
fi
${lock[@]+"${lock[@]}"} cargo nextest run --workspace --locked ${filter[@]+"${filter[@]}"}

start_scripts
if [ -z "$packages" ] || [[ " $packages " == *" telar-cli "* ]]; then
  load_metadata
  TELAR="$(jq -r .target_directory <<<"$metadata")/debug/telar"
  export TELAR
  if [[ $OSTYPE == darwin* ]]; then
    export VITEST_MAX_WORKERS="${VITEST_MAX_WORKERS:-4}"
  fi
  run_bg sdk pnpm --dir packages/telar test
  run_bg examples bash -euo pipefail -c 'examples/score/check.sh && scripts/outside.sh'
fi
wait_all
