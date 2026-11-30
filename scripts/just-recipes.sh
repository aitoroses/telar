#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
justfile="${1:-$repo_root/justfile}"
list="${2:-$repo_root/scripts/just-recipes.txt}"
list_rel="scripts/just-recipes.txt"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

just --justfile "$justfile" --dump --dump-format json | jq -r '.recipes | keys[]' | sort -u >"$work/now"
sed '/^$/d' "$list" | sort -u >"$work/listed"

failed=0

extra="$(comm -13 "$work/listed" "$work/now")"
if [ -n "$extra" ]; then
  while IFS= read -r name; do
    echo "$list: unexpected recipe '$name'; a new check belongs inside an existing just recipe (ADR 0040)" >&2
  done <<<"$extra"
  failed=1
fi

stale="$(comm -23 "$work/listed" "$work/now")"
if [ -n "$stale" ]; then
  while IFS= read -r name; do
    echo "$list: listed recipe '$name' no longer exists; remove it from $list in this PR (ADR 0040)" >&2
  done <<<"$stale"
  failed=1
fi

base=""
if git -C "$repo_root" rev-parse --verify --quiet "${TELAR_MAIN:-origin/main}" >/dev/null 2>&1; then
  base="$(git -C "$repo_root" merge-base HEAD "${TELAR_MAIN:-origin/main}" 2>/dev/null || true)"
fi
if [ -n "$base" ] && git -C "$repo_root" cat-file -e "$base:$list_rel" 2>/dev/null; then
  git -C "$repo_root" show "$base:$list_rel" | sed '/^$/d' | sort -u >"$work/before"
  grown="$(comm -13 "$work/before" "$work/listed" | grep -vx budget-ci || true)"
  if [ -n "$grown" ]; then
    while IFS= read -r name; do
      echo "$list: '$name' is not listed at $base; the allowed recipe list may only shrink (ADR 0040)" >&2
    done <<<"$grown"
    failed=1
  fi
fi

if [ "$failed" -ne 0 ]; then
  exit 1
fi

count="$(wc -l <"$work/now" | tr -d ' ')"
echo "just-recipes: $count recipes allowed"
