#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

CARGO_TARGET_DIR="$(scripts/cargo-target-dir.sh)"
export CARGO_TARGET_DIR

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
if [ "$plan_only" -eq 1 ]; then
  echo "$selected"
  exit 0
fi

case "$selected" in
  none)
    echo "test: nothing changed against ${TELAR_MAIN:-origin/main}; just test --all runs everything"
    exit 0
    ;;
  all) packages="" ;;
  affected\ *) packages="${selected#affected }" ;;
esac
echo "test: ${selected}"

if [ "${TELAR_CARGO_LOCK_HELD:-0}" != "1" ]; then
  exec scripts/cargo-target-dir.sh --run "$0" "$@"
fi

filter=()
if [ -n "$packages" ]; then
  expr=""
  for pkg in $packages; do
    expr="${expr:+$expr | }package($pkg)"
  done
  filter=(-E "$expr")
fi

lock=()
if [ -z "$packages" ] || [[ " $packages " == *" telar-core "* ]]; then
  lock=(scripts/explore-lock.sh)
fi
${lock[@]+"${lock[@]}"} cargo nextest run --workspace --locked ${filter[@]+"${filter[@]}"}
cargo test --doc --workspace --locked

if [ -z "$packages" ] || [[ " $packages " == *" telar-cli "* ]]; then
  pnpm --dir packages/telar test
  TELAR="$(jq -r .target_directory <<<"$metadata")/debug/telar"
  export TELAR
  examples/score/check.sh
  scripts/outside.sh
fi
