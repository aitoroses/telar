#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --locked -p telar-cli --manifest-path "$repo/Cargo.toml"
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/bin"
cp "$repo/target/debug/telar" "$root/bin/telar"
echo "outside: built $("$root/bin/telar" --version)"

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
  fi
  for gap in "$src"gaps/*.ts; do
    [ -e "$gap" ] || continue
    expect="$(sed -n 's|^// expect: ||p' "$gap")"
    [ -n "$expect" ] || { fail "$name/gaps/$(basename "$gap"): no // expect: line"; continue; }
    work="$(team "$gap")"
    if out="$(consume "$work" "$(basename "$gap")")"; then
      fail "$name/gaps/$(basename "$gap") now passes: move it into $name/installation.ts"
    elif grep -qF -- "$expect" <<<"$out"; then
      echo "outside gap: $name/gaps/$(basename "$gap"): $expect"
    else
      echo "$out" >&2
      fail "$name/gaps/$(basename "$gap") failed without \"$expect\""
    fi
  done
done
exit "$failed"
