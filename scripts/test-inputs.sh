#!/usr/bin/env bash
set -euo pipefail

markdown=()
while IFS= read -r file; do
  case "$file" in
    "") ;;
    docs/*.md|skills/*.md) markdown+=("$file") ;;
    */*) printf '%s\n' "$file" ;;
    *.md) markdown+=("$file") ;;
    *) printf '%s\n' "$file" ;;
  esac
done
if [ "${#markdown[@]}" -eq 0 ]; then
  exit 0
fi

if readers="$(printf '%s\n' "${markdown[@]}" | git grep --untracked -lF -f - -- crates packages examples scripts ':!scripts/test-plan-test.sh')"; then
  while IFS= read -r file; do
    case "$file" in
      scripts/check.sh|scripts/check-test.sh) continue ;;
      packages/telar/tests/*) echo crates/telar-cli/ ;;
      *) printf '%s\n' "$file" ;;
    esac
  done <<<"$readers"
elif [ "$?" -ne 1 ]; then
  echo "test: cannot determine Markdown consumers; running everything" >&2
  echo .
fi
