#!/usr/bin/env bash
# Runs each catalog installation and examples/score the way a consumer does (ADR 0005, 0012,
# telar#128): a copy in a fresh directory outside the repo, an empty home, and only the telar
# binary on PATH. Each one runs `telar init` on its entry module and `telar check`, which runs
# its scenario pack on a fake world and replays the trail.
#
# A catalog gap (catalog/*/gaps/*.ts) is a power the core lacks. Its `telar check` must fail
# with the text on its `// expect:` line. When the core gains the power the gap passes, this
# script fails, and the gap moves into its installation.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --quiet --locked -p telar-cli --manifest-path "$repo/Cargo.toml"
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/bin"
cp "$repo/target/debug/telar" "$root/bin/telar"

failed=0
fail() {
  echo "outside FAILED: $1" >&2
  failed=1
}

# A fresh team directory holding only the given modules, with its own empty home.
team() {
  local work
  work="$(mktemp -d "$root/team.XXXXXX")"
  mkdir "$work/home" "$work/team"
  cp "$@" "$work/team/"
  echo "$work"
}

# Runs telar init on the entry module, then telar check, as a consumer of the binary alone.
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
