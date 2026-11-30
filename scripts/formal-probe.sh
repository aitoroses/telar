#!/usr/bin/env bash
set -uo pipefail

shard="$1" shards="$2"
dir=.claude/skills/core-formal/mutants
out="probe-$shard.tsv"
printf 'patch\tbuild_release_s\told_s\told\tbuild_formal_s\tshallow_s\tdeep_s\tnew\tcaught_by\n' >"$out"

run() {
  "$@" 2>&1
}

for patch in $(ls "$dir"/*.patch | awk -v s="$shard" -v n="$shards" '(NR - 1) % n == s'); do
  name="$(basename "$patch" .patch)"
  expect="$(sed -n 's/^expect: //p' "$patch")"
  git apply "$patch"

  t=$SECONDS
  cargo test --release --locked -p telar-core --test formal --no-run >/dev/null 2>&1
  build_release=$((SECONDS - t))
  t=$SECONDS
  o="$(run cargo test --release --locked -p telar-core --test formal -- --include-ignored)" && s=0 || s=$?
  old_s=$((SECONDS - t))
  if [ "$s" -ne 0 ] && grep -qF -- "$expect" <<<"$o"; then old=caught; else old=missed; fi

  t=$SECONDS
  cargo test --profile formal --locked -p telar-core --test formal --no-run >/dev/null 2>&1
  build_formal=$((SECONDS - t))
  t=$SECONDS
  o="$(run cargo test --profile formal --locked -p telar-core --test formal)" && s=0 || s=$?
  shallow_s=$((SECONDS - t))
  new=missed by=- deep_s=0
  if [ "$s" -ne 0 ] && grep -qF -- "$expect" <<<"$o"; then
    new=caught by=shallow
  else
    for world in blind ack call; do
      t=$SECONDS
      o="$(run cargo test --profile formal --locked -p telar-core --test formal -- --ignored --exact "explore::tests::every_deeper_${world}_sequence_keeps_the_engine_promises")" && s=0 || s=$?
      deep_s=$((deep_s + SECONDS - t))
      if [ "$s" -ne 0 ] && grep -qF -- "$expect" <<<"$o"; then
        new=caught by="deep-$world"
        break
      fi
    done
  fi

  git apply -R "$patch"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$name" "$build_release" "$old_s" "$old" "$build_formal" "$shallow_s" "$deep_s" "$new" "$by" | tee -a "$out"
done
