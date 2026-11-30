#!/usr/bin/env bash
set -euo pipefail

telar="${TELAR:?set TELAR to a built telar binary (just test does)}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/bin"
cp "$telar" "$root/bin/telar"
echo "outside: using $("$root/bin/telar" --version)"

failed=0
fail() {
  echo "outside FAILED: $1" >&2
  failed=1
}

team() {
  local work
  work="$(mktemp -d "$root/team.XXXXXX")"
  mkdir "$work/home" "$work/team"
  cp "$@" "$work/team/"
  echo "$work"
}

consume() {
  local work="$1" entry="$2"
  (
    cd "$work/team"
    env -i HOME="$work/home" PATH="$root/bin" telar init "./$entry" &&
      env -i HOME="$work/home" PATH="$root/bin" telar check
  ) 2>&1
}

suite() {
  (cd "$1/team" && env -i HOME="$1/home" PATH="$root/bin" telar test) 2>&1
}

for src in "$repo"/catalog/[0-9]*/ "$repo/examples/score/"; do
  name="$(basename "$src")"
  if [ -f "$src/installation.mjs" ]; then
    work="$(team "$src/installation.mjs" "$src/installation.d.mts")"
    entry=installation.mjs
  else
    work="$(team "$src/installation.ts")"
    entry=installation.ts
  fi
  if out="$(consume "$work" "$entry")"; then
    echo "outside ok: $name: ${out##*$'\n'}"
  else
    echo "$out" >&2
    fail "$name"
    continue
  fi
  [ "$name" != score ] || continue
  if out="$(suite "$work")"; then
    echo "outside tested: $name: ${out##*$'\n'}"
  elif ! grep -qF NO_TESTS <<<"$out"; then
    echo "$out" >&2
    fail "$name: telar test"
  fi
done
exit "$failed"
