#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
usage() {
  echo "usage: scripts/rules.sh check [base] | write" >&2
  exit 2
}
mode=${1:-}
base=${2:-}
case $mode in
  check) ;;
  write) ;;
  *) usage ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
hits() {
  case $1 in
    cycles) { ast-bro cycles --json crates || [ $? -eq 3 ]; } | jq -r '.cycles[].members[] | "\(.)\t\(.): in an import cycle of its crate (structural, A4). Pressure: these files reach each other through their imports. Question: which type or module would let one of them stop knowing the others? Ideal: docs/structure.md#a4"' ;;
    *) ast-grep scan --filter "^$1-" --json=stream | node -e '
      const crypto = require("node:crypto");
      const fs = require("node:fs");
      for (const line of fs.readFileSync(0, "utf8").split("\n")) {
        if (!line) continue;
        const m = JSON.parse(line);
        const enclosing = m.metaVariables?.single?.ENCLOSING?.text ?? "";
        const lines = m.lines ?? "";
        const digest = crypto.createHash("sha256").update(`${enclosing}\n---\n${lines}`).digest("hex").slice(0, 16);
        const text = (m.text ?? "").replace(/\n/g, " ");
        const note = (m.note ?? "").replace(/\n/g, " ");
        const key = `${m.ruleId} ${m.file} ${digest} ${text}`;
        const msg = `${m.file}:${m.range.start.line + 1}: ${m.message}. ${note}`;
        process.stdout.write(`${key}\t${msg}\n`);
      }
    ' ;;
  esac
}
names() {
  echo cycles
  for file in rules/*.yml rules/*.failures; do
    [ -e "$file" ] && basename "${file%.*}"
  done
  if [ "$mode" = check ] && [ -n "$base" ] && git rev-parse --verify --quiet "$base" >/dev/null 2>&1; then
    git ls-tree --name-only "$base" rules/ | sed -n 's|^rules/\(.*\)\.failures$|\1|p'
  fi
}
failed=0
for name in $(names | LC_ALL=C sort -u); do
  list=rules/$name.failures
  hits "$name" | LC_ALL=C sort >"$work/hits"
  cut -f1 "$work/hits" >"$work/now"
  if [ -f "$list" ]; then
    tail -n +2 "$list" | LC_ALL=C sort >"$work/listed"
  else
    : >"$work/listed"
  fi
  if [ "$mode" = write ]; then
    if [ -s "$work/now" ]; then
      {
        echo "# scripts/rules.sh write at $(git rev-parse --short HEAD)"
        cat "$work/now"
      } >"$list"
    else
      rm -f "$list"
    fi
    continue
  fi
  LC_ALL=C comm -13 "$work/listed" "$work/now" | LC_ALL=C sort -u >"$work/new"
  while IFS= read -r key; do
    awk -F '\t' -v key="$key" '$1 == key { print $2 }' "$work/hits"
    failed=1
  done <"$work/new"
  if [ -n "$(LC_ALL=C comm -23 "$work/listed" "$work/now")" ]; then
    echo "$list: lists failures that are gone; run scripts/rules.sh write and commit the list"
    failed=1
  fi
  if [ -n "$base" ] && git cat-file -e "$base:$list" 2>/dev/null; then
    git show "$base:$list" | tail -n +2 | LC_ALL=C sort >"$work/before"
    LC_ALL=C comm -13 "$work/before" "$work/listed" >"$work/grown"
    while IFS= read -r grown; do
      echo "$list: $grown is not listed at $base; a list only shrinks, so fix the failure instead"
      failed=1
    done <"$work/grown"
  fi
  echo "$name: $(wc -l <"$work/listed" | tr -d ' ') listed"
done
exit "$failed"
