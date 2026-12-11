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
extra_cfg_test_files() {
  [ -d crates ] || return 0
  node -e '
    const fs = require("node:fs");
    const path = require("node:path");
    const walk = (dir, out) => {
      for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
        if (ent.name === "target") continue;
        const full = path.join(dir, ent.name);
        if (ent.isDirectory()) walk(full, out);
        else if (ent.isFile() && ent.name.endsWith(".rs")) out.push(full);
      }
    };
    const resolveMod = (parent, modName, pathAttr) => {
      const dir = path.dirname(parent);
      const base = path.basename(parent);
      if (pathAttr) {
        const p = path.normalize(path.join(dir, pathAttr));
        return fs.existsSync(p) ? [p] : [];
      }
      const stem = base.slice(0, -3);
      const dirs = (base === "mod.rs" || base === "lib.rs" || base === "main.rs")
        ? [dir]
        : [path.join(dir, stem)];
      const hits = [];
      for (const d of dirs) {
        for (const cand of [path.join(d, `${modName}.rs`), path.join(d, modName, "mod.rs")]) {
          if (fs.existsSync(cand)) hits.push(cand);
        }
      }
      return hits;
    };
    const scanDecls = (file, requireCfgTest) => {
      const lines = fs.readFileSync(file, "utf8").split("\n");
      const out = [];
      let attrs = [];
      for (const raw of lines) {
        const line = raw.trim();
        if (!line) continue;
        if (line.startsWith("#[")) {
          attrs.push(line);
          continue;
        }
        const m = /^(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;/.exec(line);
        if (m) {
          const stack = attrs.join("\n");
          const isCfgTest = /#\[cfg\([^)]*\btest\b/.test(stack);
          if (!requireCfgTest || isCfgTest) {
            const pm = /#\[path\s*=\s*"([^"]+)"\]/.exec(stack);
            for (const target of resolveMod(file, m[1], pm ? pm[1] : null)) out.push(target);
          }
        }
        attrs = [];
      }
      return out;
    };
    const all = [];
    walk("crates", all);
    const seen = new Set();
    const queue = [];
    for (const f of all) {
      if (!f.split(path.sep).includes("src")) continue;
      for (const target of scanDecls(f, true)) {
        if (!seen.has(target)) { seen.add(target); queue.push(target); }
      }
    }
    while (queue.length > 0) {
      const cur = queue.shift();
      for (const target of scanDecls(cur, false)) {
        if (!seen.has(target)) { seen.add(target); queue.push(target); }
      }
    }
    const covered = (f) => {
      const norm = f.split(path.sep).join("/");
      if (norm === "crates/telar-scratch/src/lib.rs") return true;
      return /(?:^|\/)(?:tests\/.*|tests|[^/]+_test|[^/]+_tests)\.rs$/.test(norm);
    };
    for (const f of [...seen].sort()) {
      if (!covered(f)) process.stdout.write(`${f.split(path.sep).join("/")}\n`);
    }
  '
}
write_ool_rules() {
  mkdir -p "$work/ool/rules"
  printf 'ruleDirs:\n  - rules\n' >"$work/ool/sgconfig.yml"
  node -e '
    const fs = require("node:fs");
    const docs = fs.readFileSync("rules/no-wall-clock-tests.yml", "utf8").split(/^---\s*$/m);
    const keep = [];
    for (const doc of docs) {
      if (!/^id:\s*no-wall-clock-tests-rust-(?:sleep|elapsed|system-time|recv-timeout|wait-until)\s*$/m.test(doc)) continue;
      const cleaned = doc.replace(/^files:\n(?:[ \t]+-[^\n]*\n)+/m, "");
      keep.push(cleaned.trim());
    }
    fs.writeFileSync(process.argv[1], keep.join("\n---\n") + "\n");
  ' "$work/ool/rules/ool.yml"
}
format_ast_grep() {
  node -e '
    const crypto = require("node:crypto");
    const fs = require("node:fs");
    const skipUnit = new Set(process.argv.slice(1));
    for (const line of fs.readFileSync(0, "utf8").split("\n")) {
      if (!line) continue;
      const m = JSON.parse(line);
      if (skipUnit.has(m.file) && m.ruleId.startsWith("no-wall-clock-tests-rust-unit-")) continue;
      const enclosing = m.metaVariables?.single?.ENCLOSING?.text ?? "";
      const lines = m.lines ?? "";
      const digest = crypto.createHash("sha256").update(`${enclosing}\n---\n${lines}`).digest("hex").slice(0, 16);
      const text = (m.text ?? "").replace(/\n/g, " ");
      const note = (m.note ?? "").replace(/\n/g, " ");
      const key = `${m.ruleId} ${m.file} ${digest} ${text}`;
      const msg = `${m.file}:${m.range.start.line + 1}: ${m.message}. ${note}`;
      process.stdout.write(`${key}\t${msg}\n`);
    }
  ' "$@"
}
hits() {
  case $1 in
    cycles) { ast-bro cycles --json crates || [ $? -eq 3 ]; } | jq -r '.cycles[].members[] | "\(.)\t\(.): in an import cycle of its crate (structural, A4). Pressure: these files reach each other through their imports. Question: which type or module would let one of them stop knowing the others? Ideal: docs/structure.md#a4"' ;;
    no-wall-clock-tests)
      extra=()
      while IFS= read -r f; do
        [ -n "$f" ] && extra+=("$f")
      done < <(extra_cfg_test_files)
      {
        ast-grep scan --filter "^$1-" --json=stream
        if [ "${#extra[@]}" -gt 0 ]; then
          write_ool_rules
          ast-grep scan --config "$work/ool/sgconfig.yml" --json=stream "${extra[@]}"
        fi
      } | format_ast_grep ${extra[@]+"${extra[@]}"} ;;
    *) ast-grep scan --filter "^$1-" --json=stream | format_ast_grep ;;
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
