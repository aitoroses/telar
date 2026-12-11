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
    const F = 0, T = 1, U = 2;
    const not3 = (v) => (v === T ? F : v === F ? T : U);
    const tokenize = (s) => {
      const toks = [];
      let i = 0, n = s.length;
      while (i < n) {
        const c = s[i];
        if (/\s/.test(c)) { i++; continue; }
        if (c === "/" && s[i + 1] === "/") { i += 2; while (i < n && s[i] !== "\n") i++; continue; }
        if (c === "/" && s[i + 1] === "*") {
          i += 2;
          for (let d = 1; i < n && d > 0; ) {
            if (s[i] === "/" && s[i + 1] === "*") { d++; i += 2; }
            else if (s[i] === "*" && s[i + 1] === "/") { d--; i += 2; }
            else i++;
          }
          continue;
        }
        const rawM = /^(?:b|c)?r(#*)"/.exec(s.slice(i));
        if (rawM) {
          const endSeq = "\"" + rawM[1];
          const start = i + rawM[0].length;
          const end = s.indexOf(endSeq, start);
          toks.push({ t: "str", v: end < 0 ? s.slice(start) : s.slice(start, end) });
          i = end < 0 ? n : end + endSeq.length;
          continue;
        }
        if (c === "\"" || ((c === "b" || c === "c") && s[i + 1] === "\"")) {
          if (c !== "\"") i++;
          i++;
          let v = "";
          while (i < n && s[i] !== "\"") {
            if (s[i] === "\\" && i + 1 < n) { v += s[i + 1]; i += 2; }
            else { v += s[i++]; }
          }
          if (i < n) i++;
          toks.push({ t: "str", v });
          continue;
        }
        if (c === "\x27" || (c === "b" && s[i + 1] === "\x27")) {
          const isByte = c === "b";
          if (isByte) i++;
          if (s[i + 1] === "\\") {
            i += 2;
            while (i < n && s[i] !== "\x27") { if (s[i] === "\\") i += 2; else i++; }
            if (i < n) i++;
            continue;
          }
          if (isByte || (i + 2 < n && s[i + 1] !== "\x27" && s[i + 2] === "\x27")) { i += 3; continue; }
          i++;
          continue;
        }
        if (c === "r" && s[i + 1] === "#" && /[A-Za-z_]/.test(s[i + 2] ?? "")) {
          let j = i + 2;
          while (j < n && /[A-Za-z0-9_]/.test(s[j])) j++;
          toks.push({ t: "ident", v: s.slice(i + 2, j) });
          i = j;
          continue;
        }
        if (/[A-Za-z_]/.test(c)) {
          let j = i + 1;
          while (j < n && /[A-Za-z0-9_]/.test(s[j])) j++;
          toks.push({ t: "ident", v: s.slice(i, j) });
          i = j;
          continue;
        }
        toks.push({ t: "p", v: c });
        i++;
      }
      return toks;
    };
    const matchClose = (toks, openIdx, openCh, closeCh) => {
      let d = 0;
      for (let i = openIdx; i < toks.length; i++) {
        if (toks[i].t === "p" && toks[i].v === openCh) d++;
        else if (toks[i].t === "p" && toks[i].v === closeCh && --d === 0) return i;
      }
      return toks.length - 1;
    };
    const cfgRequiresTest = (toks) => {
      let pos = 0;
      const parsePred = () => {
        if (pos >= toks.length || toks[pos].t !== "ident") return U;
        const name = toks[pos++].v;
        if (toks[pos]?.t === "p" && toks[pos].v === "(") {
          const end = matchClose(toks, pos, "(", ")");
          pos++;
          const args = [];
          while (pos < end) {
            args.push(parsePred());
            if (toks[pos]?.t === "p" && toks[pos].v === ",") pos++;
          }
          pos = end + 1;
          if (name === "not") return args.length === 1 ? not3(args[0]) : U;
          if (name === "all") return args.includes(F) ? F : args.every((x) => x === T) ? T : U;
          if (name === "any") return args.includes(T) ? T : args.every((x) => x === F) ? F : U;
          return U;
        }
        if (toks[pos]?.t === "p" && toks[pos].v === "=") { pos += 2; return U; }
        return name === "test" ? F : U;
      };
      return parsePred() === F;
    };
    const inspectAttr = (inner) => {
      if (inner[0]?.t === "ident" && inner[0].v === "cfg" && inner[1]?.t === "p" && inner[1].v === "(") {
        const end = matchClose(inner, 1, "(", ")");
        return { reqTest: cfgRequiresTest(inner.slice(2, end)), pathAttr: null };
      }
      if (inner[0]?.t === "ident" && inner[0].v === "path" && inner[1]?.t === "p" && inner[1].v === "=" && inner[2]?.t === "str") {
        return { reqTest: false, pathAttr: inner[2].v };
      }
      return { reqTest: false, pathAttr: null };
    };
    const parseBody = (toks, start, end) => {
      const mods = [];
      let innerCfgTest = false;
      let attrs = [];
      let i = start;
      while (i < end) {
        if (toks[i].t === "p" && toks[i].v === "#" && toks[i + 1]?.t === "p" && toks[i + 1].v === "!" && toks[i + 2]?.t === "p" && toks[i + 2].v === "[") {
          const close = matchClose(toks, i + 2, "[", "]");
          if (inspectAttr(toks.slice(i + 3, close)).reqTest) innerCfgTest = true;
          i = close + 1;
          continue;
        }
        if (toks[i].t === "p" && toks[i].v === "#" && toks[i + 1]?.t === "p" && toks[i + 1].v === "[") {
          const close = matchClose(toks, i + 1, "[", "]");
          attrs.push(inspectAttr(toks.slice(i + 2, close)));
          i = close + 1;
          continue;
        }
        let j = i;
        if (toks[j].t === "ident" && toks[j].v === "pub") {
          j++;
          if (toks[j]?.t === "p" && toks[j].v === "(") j = matchClose(toks, j, "(", ")") + 1;
        }
        if (toks[j]?.t === "ident" && toks[j].v === "mod" && toks[j + 1]?.t === "ident") {
          const name = toks[j + 1].v;
          const reqTest = attrs.some((a) => a.reqTest);
          const pathAttr = attrs.map((a) => a.pathAttr).filter(Boolean).pop() ?? null;
          attrs = [];
          if (toks[j + 2]?.t === "p" && toks[j + 2].v === ";") {
            mods.push({ kind: "out", name, reqTest, pathAttr });
            i = j + 3;
            continue;
          }
          if (toks[j + 2]?.t === "p" && toks[j + 2].v === "{") {
            const close = matchClose(toks, j + 2, "{", "}");
            const inner = parseBody(toks, j + 3, close);
            mods.push({ kind: "in", name, reqTest: reqTest || inner.innerCfgTest, pathAttr, body: inner.mods });
            i = close + 1;
            continue;
          }
        }
        attrs = [];
        if (toks[i].t === "p" && toks[i].v === "{") i = matchClose(toks, i, "{", "}") + 1;
        else if (toks[i].t === "p" && toks[i].v === "(") i = matchClose(toks, i, "(", ")") + 1;
        else if (toks[i].t === "p" && toks[i].v === "[") i = matchClose(toks, i, "[", "]") + 1;
        else i++;
      }
      return { innerCfgTest, mods };
    };
    const walkFs = (dir, out) => {
      for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
        if (ent.name === "target") continue;
        const full = path.join(dir, ent.name);
        if (ent.isDirectory()) walkFs(full, out);
        else if (ent.isFile() && ent.name.endsWith(".rs")) out.push(full);
      }
    };
    const norm = (p) => path.normalize(p).split(path.sep).join("/");
    const cache = new Map();
    const parsed = (file) => {
      if (!cache.has(file)) {
        const toks = tokenize(fs.readFileSync(file, "utf8"));
        cache.set(file, parseBody(toks, 0, toks.length));
      }
      return cache.get(file);
    };
    const fileDir = (file) => {
      const base = path.basename(file);
      const dir = path.dirname(file);
      return (base === "mod.rs" || base === "lib.rs" || base === "main.rs") ? dir : path.join(dir, base.slice(0, -3));
    };
    const resolveOut = (curDir, name, pathAttr) => {
      if (pathAttr) {
        const p = norm(path.join(curDir, pathAttr));
        return fs.existsSync(p) ? p : null;
      }
      for (const cand of [norm(path.join(curDir, `${name}.rs`)), norm(path.join(curDir, name, "mod.rs"))]) {
        if (fs.existsSync(cand)) return cand;
      }
      return null;
    };
    const prodReach = new Set();
    const testReach = new Set();
    const visitedState = new Set();
    const walkMods = (mods, curDir, inTest) => {
      for (const m of mods) {
        const childTest = inTest || m.reqTest;
        if (m.kind === "in") {
          const nextDir = m.pathAttr ? path.join(curDir, m.pathAttr) : path.join(curDir, m.name);
          walkMods(m.body, nextDir, childTest);
        } else {
          const target = resolveOut(curDir, m.name, m.pathAttr);
          if (target) visitFile(target, childTest);
        }
      }
    };
    const visitFile = (file, inTest) => {
      const nf = norm(file);
      const body = parsed(nf);
      const effectiveTest = inTest || body.innerCfgTest;
      const key = `${effectiveTest ? "T" : "P"}:${nf}`;
      if (visitedState.has(key)) return;
      visitedState.add(key);
      if (effectiveTest) testReach.add(nf);
      else prodReach.add(nf);
      walkMods(body.mods, fileDir(nf), effectiveTest);
    };
    const all = [];
    walkFs("crates", all);
    const srcFiles = all.map(norm).filter((f) => f.split("/").includes("src")).sort();
    const roots = srcFiles.filter((f) => /(?:^|\/)(?:lib|main)\.rs$|\/src\/bin\/[^/]+\.rs$/.test(f));
    for (const r of roots) visitFile(r, false);
    for (const f of srcFiles) {
      if (!prodReach.has(f) && !testReach.has(f)) visitFile(f, false);
    }
    const covered = (f) => f === "crates/telar-scratch/src/lib.rs" || /(?:^|\/)(?:tests\/.*|tests|[^/]+_test|[^/]+_tests)\.rs$/.test(f);
    for (const f of [...testReach].sort()) {
      if (!prodReach.has(f) && !covered(f)) process.stdout.write(`${f}\n`);
    }
  '
}
write_ool_rules() {
  mkdir -p "$work/ool/rules"
  printf 'ruleDirs:\n  - rules\nutilDirs:\n  - %s/utils\n' "$PWD" >"$work/ool/sgconfig.yml"
  node -e '
    const fs = require("node:fs");
    const docs = fs.readFileSync("rules/no-wall-clock-tests.yml", "utf8").split(/^---\s*$/m);
    const keep = [];
    for (const doc of docs) {
      if (!/^id:\s*no-wall-clock-tests-rust-(?:sleep|elapsed|system-time|recv-timeout|wait-until)\s*$/m.test(doc)) continue;
      const cleaned = doc.replace(/^files:[^\n]*\n(?:[ \t]+-[^\n]*\n)*/m, "");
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
