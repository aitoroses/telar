#!/usr/bin/env bash
set -euo pipefail

telar="${TELAR:?set TELAR to a built telar binary (just test does)}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/bin"
cp "$telar" "$root/bin/telar"
echo "outside: using $(env -i "$root/bin/telar" --version)"

failed=0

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

pids=()
i=0
for src in "$repo"/catalog/[0-9]*/; do
  name="$(basename "$src")"
  i=$((i + 1))
  (
    work="$(team "$src/installation.ts")"
    if out="$(consume "$work" installation.ts)"; then
      echo "outside ok: $name: ${out##*$'\n'}"
    else
      echo "$out" >&2
      echo "outside FAILED: $name" >&2
      exit 1
    fi
    if out="$(suite "$work")"; then
      echo "outside tested: $name: ${out##*$'\n'}"
    elif ! grep -qF NO_TESTS <<<"$out"; then
      echo "$out" >&2
      echo "outside FAILED: $name: telar test" >&2
      exit 1
    fi
  ) >"$root/$i.out" 2>"$root/$i.err" &
  pids+=("$!")
done

for idx in "${!pids[@]}"; do
  n=$((idx + 1))
  if ! wait "${pids[$idx]}"; then
    cat "$root/$n.out"
    cat "$root/$n.err" >&2
    failed=1
  else
    cat "$root/$n.out"
  fi
done
exit "$failed"
