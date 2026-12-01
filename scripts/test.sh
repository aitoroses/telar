#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

all=0
plan_only=0
part=""
usage() {
  echo "usage: just test [--all] [--plan] [--part formal|rest:K/N|ts]" >&2
  exit 2
}
while [ "$#" -gt 0 ]; do
  case "$1" in
    --all) all=1 ;;
    --plan) plan_only=1 ;;
    --part)
      [ "$#" -ge 2 ] || usage
      part="$2"
      shift
      ;;
    *) usage ;;
  esac
  shift
done
case "$part" in
  "" | formal | ts | rest:[1-9]*/[1-9]*) ;;
  *) usage ;;
esac

metadata="$(cargo metadata --locked --format-version 1 --no-deps)"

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
  { git diff --name-only "$base"; git ls-files --others --exclude-standard; } | sort -u
}

plan() {
  local files
  files="$(changed_files | sed '/^$/d')"
  if [ -z "$files" ]; then
    echo none
    return
  fi
  jq -r --arg files "$files" '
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

if [ "$all" -eq 1 ]; then
  selected=all
else
  selected="$(plan)"
fi

in_plan() { [ -z "$packages" ] || [[ " $packages " == *" $1 "* ]]; }
case "$selected" in
  none)
    [ "$plan_only" -eq 0 ] || { echo none; exit 0; }
    echo "test: nothing changed against ${TELAR_MAIN:-origin/main}; just test --all runs everything"
    exit 0
    ;;
  all) packages="" ;;
  affected\ *) packages="${selected#affected }" ;;
esac
skip=""
if [ "$part" = formal ] && ! in_plan telar-core; then
  skip="skip: telar-core is not in the plan"
fi
if [ "$plan_only" -eq 1 ]; then
  echo "${skip:-$selected}"
  exit 0
fi
echo "test: ${selected}"

formal="binary_id(telar-core::formal)"
selection=""
for pkg in $packages; do
  selection="${selection:+$selection | }package($pkg)"
done
nextest=(cargo nextest run --workspace --locked --no-tests=pass)

run_formal() {
  if ! in_plan telar-core; then
    echo "test: formal skipped: telar-core is not in the plan"
    return
  fi
  scripts/explore-lock.sh "${nextest[@]}" -E "$formal"
}

run_rest() {
  local expr="not $formal" partition=()
  [ -z "$selection" ] || expr="($selection) & $expr"
  [ -z "${1:-}" ] || partition=(--partition "hash:$1")
  "${nextest[@]}" -E "$expr" ${partition[@]+"${partition[@]}"}
}

run_ts() {
  cargo test --doc --workspace --locked
  if ! in_plan telar-cli; then
    echo "test: ts skipped: telar-cli is not in the plan"
    return
  fi
  "${nextest[@]}" --no-run
  pnpm --dir packages/telar test
  TELAR="$(jq -r .target_directory <<<"$metadata")/debug/telar"
  export TELAR
  examples/score/check.sh
  scripts/outside.sh
}

case "$part" in
  "")
    run_formal
    run_rest
    run_ts
    ;;
  formal) run_formal ;;
  rest:*) run_rest "${part#rest:}" ;;
  ts) run_ts ;;
esac
