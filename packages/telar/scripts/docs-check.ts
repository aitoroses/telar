import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, posix, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const SCRATCH_ROOT: string = fs.existsSync("/dev/shm") ? "/dev/shm" : tmpdir();
const SCRIPT_DIR: string = dirname(fileURLToPath(import.meta.url));
const SITE_PATHS = [
  "docs/README.md",
  "docs/structure.md",
  "docs/quickstart",
  "docs/learn",
  "docs/guides",
  "docs/reference",
] as const;
const CROSSLINK_PREFIXES = ["docs/quickstart/", "docs/learn/", "docs/guides/"] as const;
const LINK_SCAN = ["docs", "README.md", "packages/telar/README.md"] as const;

export type DocsCheckName = "examples" | "coverage" | "cross-links" | "links" | "redirects";
export interface DocsCheckOptions {
  readonly repoRoot: string;
  readonly docsSiteDirs?: readonly string[];
  readonly linkScanFiles?: readonly string[];
  readonly writeUrls?: boolean;
  readonly tsrsBin?: string;
}
export interface DocsFinding {
  readonly check: DocsCheckName;
  readonly file: string;
  readonly line: number;
  readonly message: string;
}
export interface DocsCheckResult {
  readonly ok: boolean;
  readonly findings: readonly DocsFinding[];
  readonly urls: Readonly<Record<string, readonly string[]>>;
}
export interface ExtractedPackageExports {
  readonly entries: Readonly<Record<string, readonly string[]>>;
  readonly all: readonly string[];
  readonly bins: readonly string[];
}

interface ParsedMd {
  readonly relPath: string;
  readonly lineCount: number;
  readonly fences: readonly {
    lang: string;
    code: string;
    fenceLine: number;
    codeStartLine: number;
  }[];
  readonly headings: readonly { level: number; rawText: string; slug: string; line: number }[];
  readonly anchors: ReadonlySet<string>;
  readonly nonFenceLines: readonly { line: number; text: string }[];
}
interface RefEntry {
  readonly name: string;
  readonly file: string;
  readonly anchor: string;
  readonly line: number;
  readonly endLine: number;
}

const cmp = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);
const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const stripHtml = (s: string): string => s.replace(/<[^>]+>/g, "");
const isExternal = (t: string): boolean => /^[a-z][a-z0-9+.-]+:/i.test(t) || t.startsWith("//");
const safeDecode = (s: string): string => {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
};
const adder =
  (check: DocsCheckName, out: DocsFinding[]) => (file: string, line: number, message: string) => {
    out.push({ check, file, line, message });
  };

function withScratch<T>(prefix: string, fn: (dir: string) => T): T {
  const dir = fs.mkdtempSync(join(SCRATCH_ROOT, prefix));
  try {
    return fn(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function findAsset(root: string, ...parts: readonly string[]): string | undefined {
  for (const base of [resolve(root, "packages", "telar"), resolve(SCRIPT_DIR, "..")]) {
    const p = join(base, ...parts);
    if (fs.existsSync(p)) return p;
  }
  return undefined;
}

const resolveTsrs = (root: string, bin?: string): string =>
  bin !== undefined && bin.length > 0
    ? bin.includes("/") || bin.includes("\\")
      ? resolve(bin)
      : bin
    : (findAsset(root, "node_modules", ".bin", "tsrs") ?? "tsrs");

function collectMd(root: string, paths: readonly string[]): string[] {
  const out = new Set<string>();
  const walk = (abs: string): void => {
    if (!fs.existsSync(abs)) return;
    const st = fs.statSync(abs);
    if (st.isFile()) {
      if (abs.endsWith(".md")) out.add(relative(root, abs).split(sep).join("/"));
      return;
    }
    if (!st.isDirectory()) return;
    for (const e of fs.readdirSync(abs, { withFileTypes: true })) {
      if (e.name !== "node_modules" && e.name !== ".git") walk(join(abs, e.name));
    }
  };
  for (const rel of paths) walk(resolve(root, rel));
  return [...out].toSorted(cmp);
}

export function slugifyHeading(text: string): string {
  return stripHtml(text)
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/[`*_~]/g, "")
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, "")
    .replace(/ /g, "-");
}

function parseMd(relPath: string, content: string): ParsedMd {
  const lines = content.replace(/\r\n/g, "\n").split("\n");
  const fences: { lang: string; code: string; fenceLine: number; codeStartLine: number }[] = [];
  const headings: { level: number; rawText: string; slug: string; line: number }[] = [];
  const anchors = new Set<string>();
  const nonFenceLines: { line: number; text: string }[] = [];
  const counts = new Map<string, number>();
  let open: { ch: string; len: number; lang: string; line: number; body: string[] } | undefined;

  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i] ?? "";
    const line = i + 1;
    if (open !== undefined) {
      const close = /^ {0,3}(`{3,}|~{3,})\s*$/.exec(raw)?.[1];
      if (close !== undefined && close[0] === open.ch && close.length >= open.len) {
        const { lang, line: fenceLine, body } = open;
        fences.push({ lang, code: body.join("\n"), fenceLine, codeStartLine: fenceLine + 1 });
        open = undefined;
      } else open.body.push(raw);
      continue;
    }
    const fm = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(raw);
    const ticks = fm?.[1];
    const rest = fm?.[2] ?? "";
    if (ticks !== undefined && (ticks[0] !== "`" || !rest.includes("`"))) {
      const lang = (rest.trim().split(/\s+/)[0] ?? "").toLowerCase();
      open = { ch: ticks[0] ?? "`", len: ticks.length, lang, line, body: [] };
      continue;
    }
    nonFenceLines.push({ line, text: raw });
    for (const m of raw.matchAll(/<a\b[^>]*\b(?:id|name)=["']([^"']+)["'][^>]*>/gi)) {
      if (m[1]?.trim()) anchors.add(m[1].trim());
    }
    const hm = /^ {0,3}(#{1,6})[ \t]+(.+?)(?:[ \t]+#+[ \t]*)?$/.exec(raw);
    if (hm?.[1] !== undefined && hm[2] !== undefined) {
      const base = slugifyHeading(hm[2]);
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      const slug = n === 0 ? base : `${base}-${String(n)}`;
      if (slug.length > 0) anchors.add(slug);
      headings.push({ level: hm[1].length, rawText: hm[2].trim(), slug, line });
    }
  }
  if (open !== undefined) {
    fences.push({
      lang: open.lang,
      code: open.body.join("\n"),
      fenceLine: open.line,
      codeStartLine: open.line + 1,
    });
  }
  return { relPath, lineCount: lines.length, fences, headings, anchors, nonFenceLines };
}

function parseDtsExports(dts: string, label: string): string[] {
  const re = /"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\/\/[^\n]*|\/\*[\s\S]*?\*\//g;
  const cleaned = dts.replace(re, (m) =>
    m[0] !== "/" ? m : m[1] === "*" ? m.replace(/[^\n]/g, " ") : "",
  );
  if (/(?:^|[;{}])\s*export\s+(?:type\s+)?\*/m.test(cleaned)) {
    throw new Error(`${label} uses wildcard \`export *\`, which is forbidden`);
  }
  const names = new Set<string>();
  for (const m of cleaned.matchAll(/(?:^|[;\n])\s*export\s+(?:type\s+)?\{([^}]*)\}/g)) {
    for (const raw of (m[1] ?? "").split(",")) {
      const id = (
        raw
          .trim()
          .replace(/^type\s+/, "")
          .split(/\s+as\s+/)
          .at(-1) ?? ""
      ).trim();
      if (/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(id)) names.add(id);
    }
  }
  const decl =
    /(?:^|[;\n])\s*export\s+(?:declare\s+)?(?:(?:async|abstract)\s+)?(?:function|const|let|var|class|interface|type|enum)\s+([A-Za-z_$][A-Za-z0-9_$]*)/g;
  for (const m of cleaned.matchAll(decl)) if (m[1] !== undefined) names.add(m[1]);
  return [...names].toSorted(cmp);
}

function runTsrsEmit(tsrs: string, cwd: string, tsconfig: string, outDir: string): void {
  const args = ["-p", tsconfig, "--declaration", "--emitDeclarationOnly", "--outDir", outDir];
  if (basename(tsconfig) === "tsconfig.json") args.push("--noEmit", "false");
  const res = spawnSync(tsrs, args, { cwd, encoding: "utf8" });
  if (res.error !== undefined) throw new Error(`spawn ${tsrs}: ${res.error.message}`);
  if (res.status !== 0) throw new Error(`tsrs emit failed: ${(res.stdout + res.stderr).trim()}`);
}

export function extractPackageExports(repoRoot: string, tsrsBin?: string): ExtractedPackageExports {
  const root = resolve(repoRoot);
  const pkgDir = join(root, "packages", "telar");
  const pkg: unknown = JSON.parse(fs.readFileSync(join(pkgDir, "package.json"), "utf8"));
  if (!isRec(pkg)) throw new Error("packages/telar/package.json must be a JSON object");
  const exportTypes = new Map<string, string>();
  if (isRec(pkg["exports"])) {
    for (const [sub, t] of Object.entries(pkg["exports"])) {
      if (isRec(t) && typeof t["types"] === "string") exportTypes.set(sub, t["types"]);
      else if (typeof t === "string" && t.endsWith(".d.ts")) exportTypes.set(sub, t);
    }
  }
  const bins = isRec(pkg["bin"]) ? Object.keys(pkg["bin"]).toSorted(cmp) : [];
  const tsrs = resolveTsrs(root, tsrsBin);

  return withScratch("telar-docs-dts-", (scratch) => {
    const buildCfg = join(pkgDir, "tsconfig.build.json");
    const nodeCfg = join(pkgDir, "tsconfig.node.json");
    const fallback = join(pkgDir, "tsconfig.json");
    if (fs.existsSync(buildCfg)) runTsrsEmit(tsrs, pkgDir, buildCfg, join(scratch, "dist"));
    if (fs.existsSync(nodeCfg)) runTsrsEmit(tsrs, pkgDir, nodeCfg, join(scratch, "dist", "node"));
    if (!fs.existsSync(buildCfg) && !fs.existsSync(nodeCfg) && fs.existsSync(fallback)) {
      runTsrsEmit(tsrs, pkgDir, fallback, join(scratch, "dist"));
    }
    const entries: Record<string, readonly string[]> = {};
    const all = new Set<string>();
    for (const [sub, typesRel] of [...exportTypes.entries()].toSorted(([a], [b]) => cmp(a, b))) {
      const rel = typesRel.replace(/^\.\//, "");
      const dtsPath = join(scratch, rel);
      if (!fs.existsSync(dtsPath)) throw new Error(`missing emitted ${rel} for export ${sub}`);
      const names = parseDtsExports(fs.readFileSync(dtsPath, "utf8"), `${sub} (${rel})`);
      entries[sub] = names;
      for (const n of names) all.add(n);
    }
    return { entries, all: [...all].toSorted(cmp), bins };
  });
}

function checkExamples(root: string, docs: readonly ParsedMd[], tsrsBin?: string): DocsFinding[] {
  const out: DocsFinding[] = [];
  const add = adder("examples", out);
  const blocks: { fileName: string; mdFile: string; codeStartLine: number; code: string }[] = [];
  for (const doc of docs) {
    for (const f of doc.fences) {
      if (f.lang.length === 0) add(doc.relPath, f.fenceLine, "untagged code fence");
      else if (f.lang === "ts" || f.lang === "typescript") {
        const fileName = `block_${String(blocks.length)}.ts`;
        blocks.push({
          fileName,
          mdFile: doc.relPath,
          codeStartLine: f.codeStartLine,
          code: f.code,
        });
      }
    }
  }
  if (blocks.length === 0) return out;

  const pkgDir = join(root, "packages", "telar");
  const paths: Record<string, readonly string[]> = {};
  for (const [k, rel] of [
    ["spec", "src/spec.ts"],
    ["std", "src/std.ts"],
    ["scenario", "src/scenario.ts"],
    ["contract", "src/contract.ts"],
    ["build", "node/build.ts"],
  ] as const) {
    const abs = join(pkgDir, rel);
    if (fs.existsSync(abs)) paths[`telar/${k}`] = paths[`@aitoroses/telar/${k}`] = [abs];
  }
  const tsrs = resolveTsrs(root, tsrsBin);
  const nodeTypes = findAsset(root, "node_modules", "@types", "node");

  withScratch("telar-docs-examples-", (scratch) => {
    const byFile = new Map(blocks.map((b) => [b.fileName, b]));
    for (const b of blocks) fs.writeFileSync(join(scratch, b.fileName), `${b.code}\n`, "utf8");
    const compilerOptions = {
      target: "ES2024",
      module: "NodeNext",
      moduleResolution: "NodeNext",
      lib: ["ES2024"],
      strict: true,
      noEmit: true,
      skipLibCheck: true,
      moduleDetection: "force",
      paths,
      ...(nodeTypes !== undefined ? { types: ["node"], typeRoots: [dirname(nodeTypes)] } : {}),
    };
    const cfg = join(scratch, "tsconfig.json");
    fs.writeFileSync(cfg, JSON.stringify({ compilerOptions, include: ["./*.ts"] }), "utf8");
    const res = spawnSync(tsrs, ["--noEmit", "--pretty", "false", "-p", cfg], {
      cwd: scratch,
      encoding: "utf8",
    });
    if (res.error !== undefined) {
      add(blocks[0]?.mdFile ?? "docs", 1, `spawn ${tsrs}: ${res.error.message}`);
      return;
    }
    if (res.status === 0) return;
    const output = `${res.stdout}\n${res.stderr}`;
    let matched = false;
    for (const line of output.split(/\r?\n/)) {
      const m = /^(.+?)\((\d+),(\d+)\):\s+error\s+(TS\d+):\s+(.+)$/.exec(line.trim());
      if (m === null) continue;
      matched = true;
      const b = byFile.get(basename(m[1] ?? ""));
      const diagLine = Number(m[2] ?? "1");
      const file = b?.mdFile ?? m[1] ?? "";
      const mdLine = b !== undefined ? b.codeStartLine + diagLine - 1 : diagLine;
      add(file, mdLine, `${m[4] ?? "TS"}: ${m[5] ?? ""}`);
    }
    if (!matched)
      add(blocks[0]?.mdFile ?? "docs", 1, `tsrs exited ${String(res.status)}: ${output.trim()}`);
  });
  return out;
}

function collectRefEntries(docs: readonly ParsedMd[]): {
  entries: RefEntry[];
  dups: DocsFinding[];
} {
  const entries: RefEntry[] = [];
  const dups: DocsFinding[] = [];
  const addDup = adder("coverage", dups);
  const seen = new Map<string, RefEntry>();
  for (const doc of docs) {
    if (!doc.relPath.startsWith("docs/reference/")) continue;
    for (let i = 0; i < doc.headings.length; i += 1) {
      const h = doc.headings[i];
      if (h === undefined || (h.level !== 2 && h.level !== 3)) continue;
      const sym = /^`([^`]+)`$/.exec(stripHtml(h.rawText).trim())?.[1]?.trim();
      if (sym === undefined || sym.length === 0) continue;
      const next = doc.headings.slice(i + 1).find((n) => n.level <= h.level);
      const endLine = next !== undefined ? next.line - 1 : doc.lineCount;
      const entry: RefEntry = {
        name: sym,
        file: doc.relPath,
        anchor: h.slug,
        line: h.line,
        endLine,
      };
      const prev = seen.get(sym);
      if (prev !== undefined)
        addDup(doc.relPath, h.line, `duplicate \`${sym}\` (${prev.file}:${String(prev.line)})`);
      else {
        seen.set(sym, entry);
        entries.push(entry);
      }
    }
  }
  return { entries, dups };
}

function checkCoverage(
  root: string,
  refs: readonly RefEntry[],
  dups: readonly DocsFinding[],
  tsrsBin?: string,
): DocsFinding[] {
  const out: DocsFinding[] = [...dups];
  const add = adder("coverage", out);
  const expected = new Set<string>();
  if (fs.existsSync(join(root, "packages", "telar", "package.json"))) {
    try {
      const pkg = extractPackageExports(root, tsrsBin);
      for (const s of [...pkg.all, ...pkg.bins]) expected.add(s);
    } catch (err) {
      add("packages/telar/package.json", 1, err instanceof Error ? err.message : String(err));
    }
  }
  const modPath = join(root, "crates", "telar-cli", "src", "cli", "lib", "mod.rs");
  if (fs.existsSync(modPath)) {
    const help = /const\s+HELP:\s*&str\s*=\s*"([\s\S]*?)";/.exec(
      fs.readFileSync(modPath, "utf8"),
    )?.[1];
    if (help === undefined)
      add("crates/telar-cli/src/cli/lib/mod.rs", 1, "missing `const HELP: &str`");
    else {
      for (const line of help.split("\n")) {
        const verb = /^  ([a-z][a-z0-9-]*)\b/.exec(line)?.[1];
        if (verb !== undefined) expected.add(`telar ${verb}`);
      }
    }
  }
  const documented = new Set(refs.map((e) => e.name));
  for (const sym of [...expected].toSorted(cmp))
    if (!documented.has(sym)) add("docs/reference", 1, `missing Reference entry for \`${sym}\``);
  for (const e of refs)
    if (!expected.has(e.name)) add(e.file, e.line, `stale Reference entry \`${e.name}\``);
  return out;
}

function readCodeSpan(text: string, start: number): { code: string; end: number } | undefined {
  let ticks = 0;
  while (text[start + ticks] === "`") ticks += 1;
  if (ticks === 0) return undefined;
  for (let pos = start + ticks; pos < text.length;) {
    if (text[pos] !== "`") pos += 1;
    else {
      let run = 0;
      while (text[pos + run] === "`") run += 1;
      if (run === ticks) return { code: text.slice(start + ticks, pos), end: pos + run };
      pos += run;
    }
  }
  return undefined;
}

function scanBalanced(
  text: string,
  start: number,
  open: string,
  close: string,
  skipCode: boolean,
): number {
  let i = start + 1;
  for (let d = 1; i < text.length && d > 0;) {
    if (text[i] === "\\") i += 2;
    else if (skipCode && text[i] === "`") i = readCodeSpan(text, i)?.end ?? i + 1;
    else {
      if (text[i] === open) d += 1;
      else if (text[i] === close) d -= 1;
      i += 1;
    }
  }
  return text[i - 1] === close ? i : -1;
}

function tokenizeLine(text: string): {
  links: { label: string; target: string }[];
  bareCode: string[];
} {
  const links: { label: string; target: string }[] = [];
  const bareCode: string[] = [];
  for (let i = 0; i < text.length;) {
    const ch = text[i];
    if (ch === "\\") i += 2;
    else if (ch === "`") {
      const span = readCodeSpan(text, i);
      if (span !== undefined) {
        bareCode.push(span.code);
        i = span.end;
      } else i += 1;
    } else if (ch === "[") {
      const endLabel = scanBalanced(text, i, "[", "]", true);
      const endDest =
        endLabel > 0 && text[endLabel] === "(" ? scanBalanced(text, endLabel, "(", ")", false) : -1;
      if (endDest > 0) {
        const raw = text.slice(endLabel + 1, endDest - 1).trim();
        const gt = raw.startsWith("<") ? raw.indexOf(">") : -1;
        const target = gt > 0 ? raw.slice(1, gt).trim() : (raw.split(/\s+/)[0] ?? "");
        links.push({ label: text.slice(i + 1, endLabel - 1), target });
        i = endDest;
      } else i += 1;
    } else i += 1;
  }
  return { links, bareCode };
}

function resolveDocTarget(
  fromRel: string,
  rawTarget: string,
): { file: string; anchor: string | undefined } {
  const hash = rawTarget.indexOf("#");
  const beforeHash = hash >= 0 ? rawTarget.slice(0, hash) : rawTarget;
  const q = beforeHash.indexOf("?");
  const pathPart = safeDecode(q >= 0 ? beforeHash.slice(0, q) : beforeHash);
  const anchor = hash >= 0 ? safeDecode(rawTarget.slice(hash + 1)) : undefined;
  if (pathPart.length === 0) return { file: fromRel, anchor };
  const file = pathPart.startsWith("/")
    ? posix.normalize(pathPart.slice(1))
    : posix.normalize(posix.join(posix.dirname(fromRel), pathPart));
  return { file, anchor };
}

function checkCrossLinks(docs: readonly ParsedMd[], refs: readonly RefEntry[]): DocsFinding[] {
  const out: DocsFinding[] = [];
  const add = adder("cross-links", out);
  const refByName = new Map(refs.map((e) => [e.name, e]));
  const docByPath = new Map(docs.map((d) => [d.relPath, d]));

  for (const doc of docs) {
    if (!CROSSLINK_PREFIXES.some((p) => doc.relPath.startsWith(p))) continue;
    const headingLines = new Set(doc.headings.map((h) => h.line));
    for (const { line, text } of doc.nonFenceLines) {
      if (headingLines.has(line)) continue;
      const { links, bareCode } = tokenizeLine(text);
      for (const code of bareCode) {
        const ref = refByName.get(code.trim());
        if (ref !== undefined)
          add(doc.relPath, line, `unlinked \`${ref.name}\`; link to ${ref.file}#${ref.anchor}`);
      }
      for (const link of links) {
        for (const code of tokenizeLine(link.label).bareCode) {
          const ref = refByName.get(code.trim());
          if (ref === undefined) continue;
          const res = isExternal(link.target)
            ? undefined
            : resolveDocTarget(doc.relPath, link.target);
          if (res?.file !== ref.file || res.anchor !== ref.anchor) {
            add(
              doc.relPath,
              line,
              `\`${ref.name}\` links to ${link.target}, expected ${ref.file}#${ref.anchor}`,
            );
          }
        }
      }
    }
  }
  for (const e of refs) {
    const hasLearn = docByPath.get(e.file)?.nonFenceLines.some(({ line, text }) => {
      if (line <= e.line || line > e.endLine) return false;
      return tokenizeLine(text).links.some(
        (l) =>
          l.target.length > 0 &&
          !isExternal(l.target) &&
          resolveDocTarget(e.file, l.target).file.startsWith("docs/learn/"),
      );
    });
    if (hasLearn !== true)
      add(e.file, e.line, `Reference entry \`${e.name}\` must link to ../learn/`);
  }
  return out;
}

function checkInternalLinks(
  root: string,
  linkFiles: readonly string[],
  cache: Map<string, ParsedMd>,
): DocsFinding[] {
  const out: DocsFinding[] = [];
  const add = adder("links", out);
  const load = (relPath: string): ParsedMd | undefined => {
    const hit = cache.get(relPath);
    if (hit !== undefined) return hit;
    const abs = resolve(root, relPath);
    if (!fs.existsSync(abs) || !fs.statSync(abs).isFile()) return undefined;
    const parsed = parseMd(relPath, fs.readFileSync(abs, "utf8"));
    cache.set(relPath, parsed);
    return parsed;
  };
  for (const relPath of linkFiles) {
    const doc = load(relPath);
    if (doc === undefined) continue;
    for (const { line, text } of doc.nonFenceLines) {
      for (const link of tokenizeLine(text).links) {
        if (link.target.length === 0 || isExternal(link.target)) continue;
        const res = resolveDocTarget(relPath, link.target);
        const abs = resolve(root, res.file);
        if (!fs.existsSync(abs)) {
          add(relPath, line, `broken link target "${link.target}"`);
          continue;
        }
        if (res.anchor !== undefined && res.anchor.length > 0) {
          const file = fs.statSync(abs).isDirectory()
            ? posix.join(res.file, "README.md")
            : res.file;
          const target = file.endsWith(".md") ? load(file) : undefined;
          if (target === undefined || !target.anchors.has(res.anchor)) {
            add(relPath, line, `broken anchor "#${res.anchor}" in "${link.target}"`);
          }
        }
      }
    }
  }
  return out;
}

function readJsonObj(filePath: string): Readonly<Record<string, unknown>> | string {
  try {
    const parsed: unknown = JSON.parse(fs.readFileSync(filePath, "utf8"));
    return isRec(parsed) ? parsed : "must be a JSON object";
  } catch (err) {
    return `invalid JSON: ${err instanceof Error ? err.message : String(err)}`;
  }
}

function checkRedirects(
  root: string,
  currentUrls: Readonly<Record<string, readonly string[]>>,
  writeUrls: boolean,
): DocsFinding[] {
  const out: DocsFinding[] = [];
  const add = adder("redirects", out);
  const UF = "docs/urls.json";
  const RF = "docs/redirects.json";
  const urlsPath = join(root, UF);
  const redirPath = join(root, RF);
  const redirects: Record<string, string> = {};

  if (fs.existsSync(redirPath)) {
    const raw = readJsonObj(redirPath);
    if (typeof raw === "string") add(RF, 1, raw);
    else {
      for (const [from, to] of Object.entries(raw)) {
        if (typeof to !== "string" || to.length === 0) add(RF, 1, `invalid target for "${from}"`);
        else redirects[from] = to;
      }
    }
  }
  for (const [from, to] of Object.entries(redirects)) {
    const hash = to.indexOf("#");
    const page = hash >= 0 ? to.slice(0, hash) : to;
    const anchor = hash >= 0 ? to.slice(hash + 1) : undefined;
    const anchors = currentUrls[page];
    if (from === to) add(RF, 1, `redirect "${from}" points to itself`);
    else if (anchors === undefined)
      add(RF, 1, `dangling redirect "${from}" -> "${to}" (missing page)`);
    else if (anchor !== undefined && anchor.length > 0 && !anchors.includes(anchor)) {
      add(RF, 1, `dangling redirect "${from}" -> "${to}" (missing anchor)`);
    }
  }

  if (writeUrls) {
    fs.mkdirSync(dirname(urlsPath), { recursive: true });
    fs.writeFileSync(urlsPath, `${JSON.stringify(currentUrls, null, 2)}\n`, "utf8");
    return out;
  }
  if (!fs.existsSync(urlsPath)) {
    add(UF, 1, "docs/urls.json is missing; run --write-urls");
    return out;
  }
  const rawCommitted = readJsonObj(urlsPath);
  if (typeof rawCommitted === "string") {
    add(UF, 1, rawCommitted);
    return out;
  }
  const committed: Record<string, readonly string[]> = {};
  for (const [page, val] of Object.entries(rawCommitted)) {
    if (!Array.isArray(val) || !val.every((x): x is string => typeof x === "string")) {
      add(UF, 1, `entry "${page}" must be a string array`);
      return out;
    }
    committed[page] = val;
  }

  for (const [page, anchors] of Object.entries(currentUrls)) {
    const prev = committed[page];
    if (prev === undefined) add(UF, 1, `unrecorded page "${page}"`);
    else {
      const prevSet = new Set(prev);
      for (const a of anchors) if (!prevSet.has(a)) add(UF, 1, `unrecorded anchor "${page}#${a}"`);
    }
  }
  for (const [page, prevAnchors] of Object.entries(committed)) {
    const curr = currentUrls[page];
    if (curr === undefined) {
      if (redirects[page] === undefined) add(RF, 1, `retired page "${page}" lacks redirect`);
    } else {
      const currSet = new Set(curr);
      for (const a of prevAnchors) {
        if (!currSet.has(a) && redirects[`${page}#${a}`] === undefined) {
          add(RF, 1, `retired anchor "${page}#${a}" lacks <a id="${a}"> alias or redirect`);
        }
      }
    }
  }
  return out;
}

export function runDocsCheck(options: DocsCheckOptions): DocsCheckResult {
  const root = resolve(options.repoRoot);
  const cache = new Map<string, ParsedMd>();
  const siteDocs = collectMd(root, options.docsSiteDirs ?? SITE_PATHS).map((relPath) => {
    const parsed = parseMd(relPath, fs.readFileSync(resolve(root, relPath), "utf8"));
    cache.set(relPath, parsed);
    return parsed;
  });
  const linkFiles = collectMd(root, options.linkScanFiles ?? LINK_SCAN);
  const { entries: refs, dups } = collectRefEntries(siteDocs);
  const urls: Record<string, readonly string[]> = {};
  for (const doc of siteDocs.toSorted((a, b) => cmp(a.relPath, b.relPath))) {
    urls[doc.relPath] = [...doc.anchors].toSorted(cmp);
  }
  const findings: DocsFinding[] = [
    ...checkExamples(root, siteDocs, options.tsrsBin),
    ...checkCoverage(root, refs, dups, options.tsrsBin),
    ...checkCrossLinks(siteDocs, refs),
    ...checkInternalLinks(root, linkFiles, cache),
    ...checkRedirects(root, urls, options.writeUrls === true),
  ];
  return { ok: findings.length === 0, findings, urls };
}

const invoked = process.argv[1];
const isMain =
  invoked !== undefined &&
  (() => {
    const self = fileURLToPath(import.meta.url);
    try {
      return fs.realpathSync(invoked) === fs.realpathSync(self);
    } catch {
      return resolve(invoked) === resolve(self);
    }
  })();

if (isMain) {
  const result = runDocsCheck({
    repoRoot: resolve(SCRIPT_DIR, "..", "..", ".."),
    writeUrls: process.argv.includes("--write-urls"),
  });
  for (const f of result.findings)
    process.stderr.write(`${f.check}: ${f.file}:${String(f.line)}: ${f.message}\n`);
  if (!result.ok) process.exitCode = 1;
}
