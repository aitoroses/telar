#!/usr/bin/env bash
set -euo pipefail
telar="${TELAR:?set TELAR to a built telar binary (just test does)}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$repo"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

copy() {
  mkdir -p "$1"
  git ls-files -z examples/score | while IFS= read -r -d '' file; do
    mkdir -p "$1/$(dirname "${file#examples/score/}")"
    cp "$file" "$1/${file#examples/score/}"
  done
}
team="$work/team"
copy "$team"
mkdir "$team/new-team"
cp "$telar" "$team/telar"
cp "$team/telar" "$team"/installation.{mjs,d.mts} "$team/new-team/"
(
  cd "$team"
  export PATH=""
  (
    cd new-team
    ./telar init ./installation.mjs
    ./telar check
  )
  lock="$(<telar.lock)"
  ./telar check
  test "$lock" = "$(<telar.lock)"
)

pnpm --dir packages/telar install --frozen-lockfile --silent
pnpm --dir packages/telar --silent build
build="$work/repo/examples/score"
copy "$build"
ln -s "$repo/packages" "$work/repo/packages"
pnpm --dir "$build" install --frozen-lockfile --silent
pnpm --dir "$build" --silent bundle >/dev/null
(cd "$build" && "$telar" build installation.mjs installation.d.mts --out "$work/bundle" >/dev/null)
name="$(jq -r .name "$work/bundle/score.telar.json")"
if [ "$name" != score ]; then
  echo "examples/score: telar build wrote a bundle named $name, not score." >&2
  exit 1
fi
rebuilt="$build/installation.mjs"
sha="$(node -e 'process.stdout.write(require("node:crypto").createHash("sha256").update(require("node:fs").readFileSync(process.argv[1])).digest("hex"))' "$rebuilt")"
locked="$(jq -r '.imports[] | select(.source == "./installation.mjs") | .sha256' examples/score/telar.lock)"
if [ "$sha" != "$locked" ]; then
  echo "examples/score: installation.ts builds to sha256 $sha, but telar.lock pins $locked." >&2
  echo "Run pnpm bundle in examples/score, then telar update to lock the new bundle." >&2
  exit 1
fi
echo "examples/score: team runs standalone; bundle is the build of installation.ts ($sha) and telar build packs it"
