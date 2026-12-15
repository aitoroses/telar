#!/usr/bin/env bash
set -euo pipefail
if [ -n "${TELAR_SEAT:-}" ]; then scripts/check-cargo-output.sh 'just formal-mutants' >/dev/null; fi

dir=.claude/skills/core-formal/mutants
expected="$dir/expected-misses.tsv"

fail_usage() { echo "formal-mutants: $1" >&2; exit 2; }

patches=()
if [ "$#" -eq 0 ]; then
  for patch in "$dir"/*.patch; do patches+=("$patch"); done
else
  for arg in "$@"; do
    patch="$dir/${arg%.patch}.patch"
    [ -f "$patch" ] || fail_usage "no patch $patch"
    patches+=("$patch")
  done
fi

expected_names=""
line_no=0
while IFS= read -r line || [ -n "$line" ]; do
  line_no=$((line_no + 1))
  [ -n "$line" ] || continue
  IFS=$'\t' read -r name reason tracked extra <<<"$line"
  [ -n "${name:-}" ] && [ -n "${reason:-}" ] && [ -n "${tracked:-}" ] && [ -z "${extra:-}" ] ||
    fail_usage "$expected:$line_no: write <patch>, <why it is missed> and <where the fix is tracked>, separated by tabs"
  [ -f "$dir/$name.patch" ] || fail_usage "$expected:$line_no: no patch $dir/$name.patch"
  expected_names="$expected_names $name "
done <"$expected"

active_patch=""
trap '[ -z "$active_patch" ] || git apply -R "$active_patch"' EXIT

caught=0
missed=0
unexpected=()
now_caught=()
stale=()
for patch in "${patches[@]}"; do
  name="$(basename "$patch" .patch)"
  expect="$(sed -n 's/^expect: //p' "$patch")"
  [ -n "$expect" ] || fail_usage "$patch has no 'expect:' line"
  if ! git apply --check "$patch" 2>/dev/null; then
    echo "stale $name: does not apply"
    stale+=("$name")
    continue
  fi
  start=$SECONDS
  git apply "$patch"
  active_patch="$patch"
  out="$(cargo test --release --locked -p telar-core --test formal -- --include-ignored 2>&1)" && status=0 || status=$?
  git apply -R "$patch"
  active_patch=""
  seconds=$((SECONDS - start))
  case "$expected_names" in *" $name "*) known=1 ;; *) known=0 ;; esac
  if [ "$status" -ne 0 ] && grep -qF -- "$expect" <<<"$out"; then
    caught=$((caught + 1))
    echo "caught $name (${seconds}s): $expect"
    [ "$known" -eq 0 ] || now_caught+=("$name")
  else
    missed=$((missed + 1))
    if [ "$known" -eq 1 ]; then
      echo "missed $name (${seconds}s, expected): wanted \"$expect\" (exit $status)"
    else
      echo "missed $name (${seconds}s): wanted \"$expect\" (exit $status)"
      grep -E 'violated|panicked|FAILED|^error' <<<"$out" | head -n 20 || true
      unexpected+=("$name")
    fi
  fi
done

echo "formal-mutants: ${#patches[@]} patches, $caught caught, $missed missed ($((missed - ${#unexpected[@]})) expected), ${#stale[@]} stale"
for name in ${stale[@]+"${stale[@]}"}; do
  echo "formal-mutants: $name does not apply; the code it breaks has moved, so write the same bug against the current code" >&2
done
for name in ${unexpected[@]+"${unexpected[@]}"}; do
  echo "formal-mutants: $name survived; fix the check that should catch it, or add it to $expected with why it is missed and where the fix is tracked" >&2
done
for name in ${now_caught[@]+"${now_caught[@]}"}; do
  echo "formal-mutants: $name is caught now; delete its line from $expected" >&2
done
[ "${#unexpected[@]}" -eq 0 ] && [ "${#now_caught[@]}" -eq 0 ] && [ "${#stale[@]}" -eq 0 ]
