#!/usr/bin/env bash
set -euo pipefail
telar="${TELAR:?set TELAR to a built telar binary (just test does)}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$repo"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

pnpm --dir packages/telar install --frozen-lockfile --silent
pnpm --dir packages/telar --silent build
build="$work/repo/examples/score"
mkdir -p "$build"
git ls-files -z examples/score | while IFS= read -r -d '' file; do
  mkdir -p "$build/$(dirname "${file#examples/score/}")"
  cp "$file" "$build/${file#examples/score/}"
done
ln -s "$repo/packages" "$work/repo/packages"
pnpm --dir "$build" install --frozen-lockfile --silent
pnpm --dir "$build" --silent bundle >/dev/null

team="$work/team"
mkdir -p "$team/new-team"
cp "$telar" "$team/telar"
cp "$build"/installation.{mjs,d.mts} "$build/telar.config.ts" "$team/"
cp "$telar" "$build"/installation.{mjs,d.mts} "$team/new-team/"
(
  cd "$team"
  unset "${!TELAR_@}"
  export PATH=""
  export XDG_CONFIG_HOME="$work/xdg-config"
  export XDG_DATA_HOME="$work/xdg-data"
  export XDG_STATE_HOME="$work/xdg-state"
  (
    cd new-team
    ./telar init ./installation.mjs
    ./telar check
  )
  ./telar update >/dev/null
  lock="$(<telar.lock)"
  ./telar check
  test "$lock" = "$(<telar.lock)"
  ./telar build installation.mjs installation.d.mts --out "$work/bundle" >/dev/null
)
name="$(jq -r .name "$work/bundle/score.telar.json")"
if [ "$name" != score ]; then
  echo "examples/score: telar build wrote a bundle named $name, not score." >&2
  exit 1
fi
echo "examples/score: installation.ts builds with telar-module, the team runs it with telar alone, and telar build packs it"
