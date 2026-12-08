import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, posix, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import type { Nodes, PhrasingContent, Root } from "mdast";
import { fromMarkdown } from "mdast-util-from-markdown";

const SCRATCH_ROOT: string = fs.existsSync("/dev/shm") ? "/dev/shm" : tmpdir();
const SCRIPT_DIR: string = dirname(fileURLToPath(import.meta.url));
const SITE_PATHS =
  "docs/README.md docs/structure.md docs/quickstart docs/learn docs/guides docs/reference".split(
    " ",
  );
const CROSSLINK_PREFIXES = ["docs/quickstart/", "docs/learn/", "docs/guides/"] as const;
const LINK_SCAN = ["docs", "README.md", "packages/telar/README.md"] as const;
const TS_LANGS = new Set(["ts", "typescript"]);
const NON_CODE_LANGS = new Set("sh text json jsonc sql toml yaml mermaid pseudo".split(" "));
const HTML_TOKEN_RE = /<!--(?:>|->|[\s\S]*?(?:-->|$))|<[a-zA-Z](?:"[^"]*"|'[^']*'|[^'">])*>/g;
const HTML_ATTR_RE = /([a-zA-Z_:][\w:.-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`/]+)))?/g;
const UNRESOLVED_REF_RE = /\[([^[\]]+)\]\[([^[\]]*)\]/g;
const ESCAPED_PUNCT_RE = /\\([!"#$%&'()*+,\-./:;<=>?@[\\\]^_`{|}~])/g;
const QUOTE_PREFIX_RE = /\n(?:[ \t]*>[ \t]?)+/g;
const LINE_ANCHOR_RE = /^L\d+(?:-L\d+)?$/;
const CALL_HEAD_RE = /^([A-Za-z_$][A-Za-z0-9_$]*)(?:<[^<>]*>)?\s*\(/;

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

interface MdCodeSpan {
  readonly code: string;
  readonly line: number;
}
interface MdLink {
  readonly target: string;
  readonly line: number;
  readonly refKey?: string;
  readonly codeSpans: readonly MdCodeSpan[];
}
interface ParsedMd {
  readonly relPath: string;
  readonly lineCount: number;
  readonly fences: readonly { lang: string; code: string; line: number; codeLine: number }[];
  readonly headings: readonly {
    level: number;
    sym: string | undefined;
    slug: string;
    line: number;
  }[];
  readonly anchors: ReadonlySet<string>;
  readonly bareCode: readonly MdCodeSpan[];
  readonly links: readonly MdLink[];
  readonly unresolvedRefs: readonly { readonly name: string; readonly line: number }[];
  readonly refDefs: ReadonlyMap<string, { readonly target: string; readonly line: number }>;
}
interface RefEntry {
  readonly name: string;
  readonly file: string;
  readonly anchor: string;
  readonly line: number;
  readonly endLine: number;
}

const cmp = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);
const normRef = (s: string): string => s.trim().replace(/\s+/g, " ").toLowerCase();
const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const stripHtml = (s: string): string => s.replace(/<[^>]+>/g, "");
const isExternal = (t: string): boolean => /^[a-z][a-z0-9+.-]+:/i.test(t) || t.startsWith("//");
const splitHash = (s: string): readonly [string, string | undefined] => {
  const h = s.indexOf("#");
  return h >= 0 ? [s.slice(0, h), s.slice(h + 1)] : [s, undefined];
};
const safeDecode = (s: string): string => {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
};
const adder =
  (check: DocsCheckName, out: DocsFinding[]) =>
  (file: string, line: number, message: string): DocsFinding[] => {
    out.push({ check, file, line, message });
    return out;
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
    for (const e of fs.readdirSync(abs, { withFileTypes: true }))
      if (e.name !== "node_modules" && e.name !== ".git") walk(join(abs, e.name));
  };
  for (const rel of paths) walk(resolve(root, rel));
  return [...out].toSorted(cmp);
}

const normCode = (s: string): string => s.replace(/\s+/g, " ").trim();
const nodeLine = (node: Nodes): number => node.position?.start.line ?? 1;

function slugifyPlain(text: string): string {
  return text
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, "")
    .replace(/\s/g, "-");
}

export function slugifyHeading(text: string): string {
  return slugifyPlain(
    stripHtml(text)
      .replace(/\[([^\]]+)\](?:\([^)]*\)|\[[^\]]*\])/g, "$1")
      .replace(/[`*~]/g, ""),
  );
}

function phrasingText(nodes: readonly PhrasingContent[]): string {
  let out = "";
  for (const n of nodes) {
    if (n.type === "text" || n.type === "inlineCode") out += n.value;
    else if (n.type === "break") out += " ";
    else if (n.type === "image" || n.type === "imageReference") out += n.alt ?? "";
    else if ("children" in n) out += phrasingText(n.children);
  }
  return out;
}

function collectHtmlAnchors(nodes: readonly Nodes[], anchors: Set<string>): void {
  for (const n of nodes) {
    if (n.type === "html") {
      for (const tok of n.value.matchAll(HTML_TOKEN_RE)) {
        const tag = tok[0];
        if (!/^<a[\s>]/i.test(tag)) continue;
        for (const m of tag.slice(2, -1).matchAll(HTML_ATTR_RE)) {
          const attr = m[1]?.toLowerCase();
          if (attr !== "id" && attr !== "name") continue;
          const id = (m[2] ?? m[3] ?? m[4])?.trim();
          if (id !== undefined && id.length > 0) anchors.add(id);
        }
      }
    } else if ("children" in n) collectHtmlAnchors(n.children, anchors);
  }
}

function collectInlineCode(nodes: readonly PhrasingContent[]): MdCodeSpan[] {
  const out: MdCodeSpan[] = [];
  const walk = (list: readonly PhrasingContent[]): void => {
    for (const n of list) {
      if (n.type === "inlineCode") out.push({ code: normCode(n.value), line: nodeLine(n) });
      else if ("children" in n) walk(n.children);
    }
  };
  walk(nodes);
  return out;
}

function rawUnescapedText(
  node: { readonly value: string; readonly position?: Nodes["position"] },
  source: string,
): string {
  const start = node.position?.start.offset;
  const end = node.position?.end.offset;
  if (start === undefined || end === undefined) return node.value;
  return source
    .slice(start, end)
    .replace(QUOTE_PREFIX_RE, "\n")
    .replace(ESCAPED_PUNCT_RE, (_m, ch: string) =>
      ch === "[" ? "\uFFFC" : ch === "]" ? "\uFFFD" : ch,
    );
}

const restoreEscapedBrackets = (s: string): string =>
  s
    .replace(/\uFFFC/g, "[")
    .replace(/\uFFFD/g, "]")
    .replace(/\s+/g, " ")
    .trim();

function collectUnresolvedRefs(
  nodes: readonly PhrasingContent[],
  source: string,
  out: { name: string; line: number }[],
): void {
  const runs: { text: string; line: number }[][] = [[]];
  const push = (seg: { text: string; line: number }): void => {
    runs.at(-1)?.push(seg);
  };
  const visit = (n: PhrasingContent): void => {
    if (
      n.type === "link" ||
      n.type === "linkReference" ||
      n.type === "image" ||
      n.type === "imageReference" ||
      n.type === "html"
    ) {
      if ((runs.at(-1)?.length ?? 0) > 0) runs.push([]);
    } else if (n.type === "text") push({ text: rawUnescapedText(n, source), line: nodeLine(n) });
    else if (n.type === "inlineCode")
      push({ text: n.value.replace(/[[\]]/g, " "), line: nodeLine(n) });
    else if (n.type === "break") push({ text: "\n", line: nodeLine(n) });
    else if ("children" in n) for (const c of n.children) visit(c);
  };
  for (const n of nodes) visit(n);
  for (const run of runs) {
    if (run.length === 0) continue;
    const joined = run.map((s) => s.text).join("");
    for (const m of joined.matchAll(UNRESOLVED_REF_RE)) {
      const idx = m.index;
      if (idx > 0 && /[A-Za-z0-9_$!]/.test(joined[idx - 1] ?? "")) continue;
      const rawLabel = restoreEscapedBrackets(m[1] ?? "");
      if (rawLabel.length === 0) continue;
      const rawRef = restoreEscapedBrackets(m[2] ?? "");
      let pos = 0;
      let line = run[0]?.line ?? 1;
      for (const seg of run) {
        if (idx < pos + seg.text.length) {
          line = seg.line + (seg.text.slice(0, idx - pos).match(/\n/g)?.length ?? 0);
          break;
        }
        pos += seg.text.length;
      }
      out.push({ name: rawRef.length > 0 ? rawRef : rawLabel, line });
    }
  }
}

function parseMd(relPath: string, content: string): ParsedMd {
  const normalized = content.replace(/\r\n/g, "\n");
  const lineCount = normalized.split("\n").length;
  const tree: Root = fromMarkdown(normalized);
  const fences: { lang: string; code: string; line: number; codeLine: number }[] = [];
  const headings: { level: number; sym: string | undefined; slug: string; line: number }[] = [];
  const anchors = new Set<string>();
  const bareCode: MdCodeSpan[] = [];
  const links: MdLink[] = [];
  const unresolvedRefs: { name: string; line: number }[] = [];
  const refDefs = new Map<string, { target: string; line: number }>();
  const counts = new Map<string, number>();

  const collectDefs = (node: Nodes): void => {
    if (node.type === "definition") {
      const key = normRef(node.identifier);
      if (!refDefs.has(key)) refDefs.set(key, { target: node.url.trim(), line: nodeLine(node) });
    } else if ("children" in node) for (const c of node.children) collectDefs(c);
  };
  collectDefs(tree);

  const walk = (node: Nodes): void => {
    if (node.type === "code") {
      const line = nodeLine(node);
      const off = node.position?.start.offset;
      const ch = off !== undefined ? normalized[off] : undefined;
      const codeLine = ch === "`" || ch === "~" ? line + 1 : line;
      fences.push({
        lang: (node.lang ?? "").trim().toLowerCase(),
        code: node.value,
        line,
        codeLine,
      });
      return;
    }
    if (node.type === "html") {
      collectHtmlAnchors([node], anchors);
      return;
    }
    if (node.type === "inlineCode") {
      bareCode.push({ code: normCode(node.value), line: nodeLine(node) });
      return;
    }
    if (node.type === "link") {
      links.push({
        target: node.url.trim(),
        line: nodeLine(node),
        codeSpans: collectInlineCode(node.children),
      });
      collectHtmlAnchors(node.children, anchors);
      return;
    }
    if (node.type === "linkReference") {
      const refKey = normRef(node.identifier);
      const def = refDefs.get(refKey);
      const codeSpans = collectInlineCode(node.children);
      if (def !== undefined)
        links.push({ target: def.target, line: nodeLine(node), refKey, codeSpans });
      else {
        unresolvedRefs.push({ name: node.label ?? node.identifier, line: nodeLine(node) });
        bareCode.push(...codeSpans);
      }
      collectHtmlAnchors(node.children, anchors);
      return;
    }
    if (node.type === "heading") {
      const base = slugifyPlain(phrasingText(node.children));
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      const slug = n === 0 ? base : `${base}-${String(n)}`;
      if (slug.length > 0) anchors.add(slug);
      const meaningful = node.children.filter(
        (c) => c.type !== "html" && !(c.type === "text" && c.value.trim().length === 0),
      );
      const only = meaningful.length === 1 ? meaningful[0] : undefined;
      const rawSym = only?.type === "inlineCode" ? normCode(only.value) : "";
      headings.push({
        level: node.depth,
        sym: rawSym.length > 0 ? rawSym : undefined,
        slug,
        line: nodeLine(node),
      });
      collectUnresolvedRefs(node.children, normalized, unresolvedRefs);
    } else if (node.type === "paragraph")
      collectUnresolvedRefs(node.children, normalized, unresolvedRefs);
    if ("children" in node) for (const c of node.children) walk(c);
  };
  walk(tree);

  return {
    relPath,
    lineCount,
    fences,
    headings,
    anchors,
    bareCode,
    links,
    unresolvedRefs,
    refDefs,
  };
}

function parseDtsExports(dts: string, label: string): string[] {
  const re = /"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\/\/[^\n]*|\/\*[\s\S]*?\*\//g;
  const cleaned = dts.replace(re, (m) =>
    m[0] !== "/" ? m : m[1] === "*" ? m.replace(/[^\n]/g, " ") : "",
  );
  if (/(?:^|[;{}])\s*export\s+(?:type\s+)?\*/m.test(cleaned))
    throw new Error(`${label} uses wildcard \`export *\`, which is forbidden`);
  const names = new Set<string>();
  for (const m of cleaned.matchAll(/(?:^|[;\n])\s*export\s+(?:type\s+)?\{([^}]*)\}/g)) {
    for (const raw of (m[1] ?? "").split(",")) {
      const part = raw.trim().replace(/^type\s+/, "");
      const id = (part.split(/\s+as\s+/).at(-1) ?? "").trim();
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
    const [bCfg, nCfg, fCfg] = [
      join(pkgDir, "tsconfig.build.json"),
      join(pkgDir, "tsconfig.node.json"),
      join(pkgDir, "tsconfig.json"),
    ];
    if (fs.existsSync(bCfg)) runTsrsEmit(tsrs, pkgDir, bCfg, join(scratch, "dist"));
    if (fs.existsSync(nCfg)) runTsrsEmit(tsrs, pkgDir, nCfg, join(scratch, "dist", "node"));
    if (!fs.existsSync(bCfg) && !fs.existsSync(nCfg) && fs.existsSync(fCfg))
      runTsrsEmit(tsrs, pkgDir, fCfg, join(scratch, "dist"));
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
  const blocks: { name: string; file: string; start: number; code: string }[] = [];
  for (const doc of docs) {
    for (const f of doc.fences) {
      if (f.lang.length === 0) add(doc.relPath, f.line, "untagged code fence");
      else if (TS_LANGS.has(f.lang)) {
        const name = `block_${String(blocks.length)}.ts`;
        blocks.push({ name, file: doc.relPath, start: f.codeLine, code: f.code });
      } else if (!NON_CODE_LANGS.has(f.lang))
        add(doc.relPath, f.line, `unsupported code fence tag "${f.lang}"`);
    }
  }
  if (blocks.length === 0) return out;

  const pkgDir = join(root, "packages", "telar");
  const paths: Record<string, readonly string[]> = {};
  const specs =
    "spec:src/spec.ts std:src/std.ts scenario:src/scenario.ts contract:src/contract.ts build:node/build.ts";
  for (const pair of specs.split(" ")) {
    const [k, rel] = pair.split(":");
    const abs = k !== undefined && rel !== undefined ? join(pkgDir, rel) : "";
    if (k !== undefined && abs.length > 0 && fs.existsSync(abs))
      paths[`telar/${k}`] = paths[`@aitoroses/telar/${k}`] = [abs];
  }
  const tsrs = resolveTsrs(root, tsrsBin);
  const nodeTypes = findAsset(root, "node_modules", "@types", "node");

  withScratch("telar-docs-examples-", (scratch) => {
    const byFile = new Map(blocks.map((b) => [b.name, b]));
    for (const b of blocks) fs.writeFileSync(join(scratch, b.name), `${b.code}\n`, "utf8");
    const cfg = join(scratch, "tsconfig.json");
    const typesOpt =
      nodeTypes !== undefined ? { types: ["node"], typeRoots: [dirname(nodeTypes)] } : {};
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
      ...typesOpt,
    };
    fs.writeFileSync(cfg, JSON.stringify({ compilerOptions, include: ["./*.ts"] }), "utf8");
    const res = spawnSync(tsrs, ["--noEmit", "--pretty", "false", "-p", cfg], {
      cwd: scratch,
      encoding: "utf8",
    });
    if (res.error !== undefined)
      add(blocks[0]?.file ?? "docs", 1, `spawn ${tsrs}: ${res.error.message}`);
    else if (res.status !== 0) {
      const output = `${res.stdout}\n${res.stderr}`;
      let matched = false;
      for (const line of output.split(/\r?\n/)) {
        const m = /^(.+?)\((\d+),(\d+)\):\s+error\s+(TS\d+):\s+(.+)$/.exec(line.trim());
        if (m === null) continue;
        matched = true;
        const b = byFile.get(basename(m[1] ?? ""));
        const diagLine = Number(m[2] ?? "1");
        const mdLine = b !== undefined ? b.start + diagLine - 1 : diagLine;
        add(b?.file ?? m[1] ?? "", mdLine, `${m[4] ?? "TS"}: ${m[5] ?? ""}`);
      }
      if (!matched)
        add(blocks[0]?.file ?? "docs", 1, `tsrs exited ${String(res.status)}: ${output.trim()}`);
    }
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
      if (h === undefined || (h.level !== 2 && h.level !== 3) || h.sym === undefined) continue;
      const sym = h.sym;
      const next = doc.headings.slice(i + 1).find((n) => n.level <= h.level);
      const endLine = next !== undefined ? next.line - 1 : doc.lineCount;
      const prev = seen.get(sym);
      if (prev !== undefined)
        addDup(doc.relPath, h.line, `duplicate \`${sym}\` (${prev.file}:${String(prev.line)})`);
      else {
        const entry = { name: sym, file: doc.relPath, anchor: h.slug, line: h.line, endLine };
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
  const argsPath = join(root, "crates", "telar-cli", "src", "cli", "lib", "args.rs");
  if (fs.existsSync(argsPath)) {
    const verbs = /enum\s+Verb\s*\{([\s\S]*?)\n\}/.exec(fs.readFileSync(argsPath, "utf8"))?.[1];
    if (verbs === undefined) add("crates/telar-cli/src/cli/lib/args.rs", 1, "missing `enum Verb`");
    else
      for (const line of verbs.split("\n")) {
        const variant = /^ {4}([A-Z][A-Za-z0-9]*)\b/.exec(line)?.[1];
        if (variant === undefined) continue;
        const verb = variant.replace(
          /[A-Z]/g,
          (c, i: number) => `${i > 0 ? "-" : ""}${c.toLowerCase()}`,
        );
        expected.add(`telar ${verb}`);
      }
  }
  const documented = new Set(refs.map((e) => e.name));
  for (const sym of [...expected].toSorted(cmp))
    if (!documented.has(sym)) add("docs/reference", 1, `missing Reference entry for \`${sym}\``);
  for (const e of refs)
    if (!expected.has(e.name)) add(e.file, e.line, `stale Reference entry \`${e.name}\``);
  return out;
}

function resolveDocTarget(
  fromRel: string,
  rawTarget: string,
): { file: string; anchor: string | undefined } {
  const [beforeHash, rawAnchor] = splitHash(rawTarget);
  const q = beforeHash.indexOf("?");
  const pathPart = safeDecode(q >= 0 ? beforeHash.slice(0, q) : beforeHash);
  const anchor = rawAnchor !== undefined ? safeDecode(rawAnchor) : undefined;
  if (pathPart.length === 0) return { file: fromRel, anchor };
  const file = pathPart.startsWith("/")
    ? posix.normalize(pathPart.slice(1))
    : posix.normalize(posix.join(posix.dirname(fromRel), pathPart));
  return { file, anchor };
}

function callSpanHead(code: string): string | undefined {
  const m = CALL_HEAD_RE.exec(code);
  if (m?.[1] === undefined || !code.endsWith(")")) return undefined;
  let depth = 0;
  let quote: string | undefined;
  for (let i = m[0].length - 1; i < code.length; i += 1) {
    const ch = code[i];
    if (quote !== undefined) {
      if (ch === "\\") i += 1;
      else if (ch === quote) quote = undefined;
    } else if (ch === '"' || ch === "'") quote = ch;
    else if (ch === "(") depth += 1;
    else if (ch === ")") {
      depth -= 1;
      if (depth === 0) return i === code.length - 1 ? m[1] : undefined;
    }
  }
  return undefined;
}

function lookupRefEntry(
  code: string,
  refByName: ReadonlyMap<string, RefEntry>,
): RefEntry | undefined {
  const exact = refByName.get(code);
  if (exact !== undefined) return exact;
  const head = callSpanHead(code);
  return head !== undefined ? refByName.get(head) : undefined;
}

function checkCrossLinks(docs: readonly ParsedMd[], refs: readonly RefEntry[]): DocsFinding[] {
  const out: DocsFinding[] = [];
  const add = adder("cross-links", out);
  const refByName = new Map(refs.map((e) => [e.name, e]));
  const docByPath = new Map(docs.map((d) => [d.relPath, d]));
  const isLearnHeading = (from: string, target: string): boolean => {
    if (target.length === 0 || isExternal(target)) return false;
    const res = resolveDocTarget(from, target);
    return (
      res.file.startsWith("docs/learn/") &&
      Boolean(res.anchor) &&
      docByPath.get(res.file)?.headings.some((h) => h.slug === res.anchor) === true
    );
  };
  for (const doc of docs) {
    if (!CROSSLINK_PREFIXES.some((p) => doc.relPath.startsWith(p))) continue;
    for (const span of doc.bareCode) {
      const ref = lookupRefEntry(span.code, refByName);
      if (ref !== undefined)
        add(doc.relPath, span.line, `unlinked \`${ref.name}\`; link to ${ref.file}#${ref.anchor}`);
    }
    for (const l of doc.links) {
      for (const span of l.codeSpans) {
        const ref = lookupRefEntry(span.code, refByName);
        if (ref === undefined) continue;
        const res = isExternal(l.target) ? undefined : resolveDocTarget(doc.relPath, l.target);
        if (res?.file !== ref.file || res.anchor !== ref.anchor)
          add(
            doc.relPath,
            span.line,
            `\`${ref.name}\` links to ${l.target}, expected ${ref.file}#${ref.anchor}`,
          );
      }
    }
  }
  for (const e of refs) {
    const refDoc = docByPath.get(e.file);
    const ok = refDoc?.links.some(
      (l) => l.line > e.line && l.line <= e.endLine && isLearnHeading(e.file, l.target),
    );
    if (ok !== true)
      add(e.file, e.line, `Reference entry \`${e.name}\` must link to a Learn heading`);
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
  const checkTarget = (relPath: string, line: number, rawTarget: string): void => {
    if (rawTarget.length === 0 || isExternal(rawTarget)) return;
    const res = resolveDocTarget(relPath, rawTarget);
    const abs = resolve(root, res.file);
    if (!fs.existsSync(abs)) add(relPath, line, `broken link target "${rawTarget}"`);
    else if (res.anchor !== undefined && res.anchor.length > 0) {
      const file = fs.statSync(abs).isDirectory() ? posix.join(res.file, "README.md") : res.file;
      const ok = file.endsWith(".md")
        ? load(file)?.anchors.has(res.anchor) === true
        : LINE_ANCHOR_RE.test(res.anchor);
      if (!ok) add(relPath, line, `broken anchor "#${res.anchor}" in "${rawTarget}"`);
    }
  };
  for (const relPath of linkFiles) {
    const doc = load(relPath);
    if (doc === undefined) continue;
    const usedDefs = new Set<string>();
    for (const u of doc.unresolvedRefs)
      add(relPath, u.line, `unresolved reference link "[${u.name}]"`);
    for (const link of doc.links) {
      if (link.refKey !== undefined) usedDefs.add(link.refKey);
      checkTarget(relPath, link.line, link.target);
    }
    for (const [key, def] of doc.refDefs)
      if (!usedDefs.has(key)) checkTarget(relPath, def.line, def.target);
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

function mergeUrlBaseline(
  committed: Readonly<Record<string, readonly string[]>>,
  currentUrls: Readonly<Record<string, readonly string[]>>,
  redirects: Readonly<Record<string, string>>,
): Record<string, readonly string[]> {
  const byPage = new Map<string, Set<string>>();
  const fragmentKeys = new Set<string>();
  const ensure = (page: string): Set<string> => {
    let set = byPage.get(page);
    if (set === undefined) {
      set = new Set<string>();
      byPage.set(page, set);
    }
    return set;
  };
  for (const [key, anchors] of [...Object.entries(committed), ...Object.entries(currentUrls)]) {
    const [page, anchor] = splitHash(key);
    if (anchor !== undefined && anchor.length > 0) fragmentKeys.add(key);
    else {
      const set = ensure(page);
      for (const a of anchors) set.add(a);
    }
  }
  for (const from of Object.keys(redirects)) {
    const [fromPage, fromAnchor] = splitHash(from);
    if (fromAnchor === undefined) ensure(fromPage);
    else if (fromAnchor.length > 0) fragmentKeys.add(from);
  }
  const standalone: string[] = [];
  for (const key of fragmentKeys) {
    const [page, anchor] = splitHash(key);
    if (anchor !== undefined && byPage.has(page)) byPage.get(page)?.add(anchor);
    else standalone.push(key);
  }
  const merged: Record<string, readonly string[]> = {};
  for (const key of [...byPage.keys(), ...standalone].toSorted(cmp))
    merged[key] = [...(byPage.get(key) ?? [])].toSorted(cmp);
  return merged;
}

function formatUrlsManifest(urls: Readonly<Record<string, readonly string[]>>): string {
  const entries = Object.entries(urls).map(
    ([page, anchors]) =>
      `  ${JSON.stringify(page)}: [${anchors.map((a) => JSON.stringify(a)).join(", ")}]`,
  );
  return entries.length === 0 ? "{}\n" : `{\n${entries.join(",\n")}\n}\n`;
}

function checkRedirects(
  root: string,
  currentUrls: Readonly<Record<string, readonly string[]>>,
  writeUrls: boolean,
): DocsFinding[] {
  const out: DocsFinding[] = [];
  const add = adder("redirects", out);
  const [UF, RF] = ["docs/urls.json", "docs/redirects.json"] as const;
  const [urlsPath, redirPath] = [join(root, UF), join(root, RF)];
  const redirects: Record<string, string> = {};
  const reportedSurviving = new Set<string>();

  if (fs.existsSync(redirPath)) {
    const raw = readJsonObj(redirPath);
    if (typeof raw === "string") add(RF, 1, raw);
    else
      for (const [from, to] of Object.entries(raw))
        if (typeof to !== "string" || to.length === 0) add(RF, 1, `invalid target for "${from}"`);
        else redirects[from] = to;
  }
  for (const [from, to] of Object.entries(redirects)) {
    const [fromPage, fromAnchor] = splitHash(from);
    const [toPage, toAnchor] = splitHash(to);
    const toAnchors = currentUrls[toPage];
    if (fromPage.length === 0 || fromAnchor === "") add(RF, 1, `invalid redirect source "${from}"`);
    else if (from === to) add(RF, 1, `redirect "${from}" points to itself`);
    else if (toAnchors === undefined)
      add(RF, 1, `dangling redirect "${from}" -> "${to}" (missing page)`);
    else if (toAnchor !== undefined && (toAnchor.length === 0 || !toAnchors.includes(toAnchor)))
      add(RF, 1, `dangling redirect "${from}" -> "${to}" (missing anchor)`);
    else if (fromAnchor === undefined && currentUrls[fromPage] !== undefined)
      add(RF, 1, `redirect "${from}" conflicts with live page`);
    else if (
      fromAnchor !== undefined &&
      currentUrls[fromPage] !== undefined &&
      !currentUrls[fromPage].includes(fromAnchor)
    ) {
      reportedSurviving.add(from);
      add(
        RF,
        1,
        `retired anchor "${from}" on surviving page lacks rendered <a id="${fromAnchor}"> alias`,
      );
    }
  }

  const committed: Record<string, readonly string[]> = {};
  if (fs.existsSync(urlsPath)) {
    const raw = readJsonObj(urlsPath);
    if (typeof raw === "string") return add(UF, 1, raw);
    for (const [page, val] of Object.entries(raw)) {
      if (!Array.isArray(val) || !val.every((x): x is string => typeof x === "string"))
        return add(UF, 1, `entry "${page}" must be a string array`);
      committed[page] = val;
    }
    if (!writeUrls) {
      for (const [page, anchors] of Object.entries(currentUrls)) {
        const prev = committed[page];
        if (prev === undefined) add(UF, 1, `unrecorded page "${page}"`);
        else
          for (const a of anchors)
            if (!prev.includes(a)) add(UF, 1, `unrecorded anchor "${page}#${a}"`);
      }
    }
    for (const [key, prevAnchors] of Object.entries(committed)) {
      const [page, keyAnchor] = splitHash(key);
      const curr = currentUrls[page];
      const anchors = keyAnchor !== undefined && keyAnchor.length > 0 ? [keyAnchor] : prevAnchors;
      if (curr === undefined) {
        const pageTo = redirects[page];
        if (keyAnchor === undefined && pageTo === undefined)
          add(RF, 1, `retired page "${page}" lacks redirect`);
        const [toPage, toAnchor] =
          pageTo !== undefined ? splitHash(pageTo) : [undefined, undefined];
        const toAnchors = toPage !== undefined ? currentUrls[toPage] : undefined;
        for (const a of anchors) {
          const ok =
            redirects[`${page}#${a}`] !== undefined ||
            (toAnchors?.includes(a) === true && (toAnchor === undefined || toAnchor === a));
          if (!ok) add(RF, 1, `retired anchor "${page}#${a}" lacks redirect or target anchor`);
        }
      } else
        for (const a of anchors)
          if (!curr.includes(a) && !reportedSurviving.has(`${page}#${a}`))
            add(
              RF,
              1,
              `retired anchor "${page}#${a}" on surviving page lacks rendered <a id="${a}"> alias`,
            );
    }
  } else if (!writeUrls) return add(UF, 1, "docs/urls.json is missing; run --write-urls");

  if (writeUrls && out.length === 0) {
    const merged = mergeUrlBaseline(committed, currentUrls, redirects);
    fs.mkdirSync(dirname(urlsPath), { recursive: true });
    fs.writeFileSync(urlsPath, formatUrlsManifest(merged), "utf8");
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
  for (const doc of siteDocs.toSorted((a, b) => cmp(a.relPath, b.relPath)))
    urls[doc.relPath] = [...doc.anchors].toSorted(cmp);
  const findings: DocsFinding[] = [
    ...checkExamples(root, siteDocs, options.tsrsBin),
    ...checkCoverage(root, refs, dups, options.tsrsBin),
    ...checkCrossLinks(siteDocs, refs),
    ...checkInternalLinks(root, linkFiles, cache),
    ...checkRedirects(root, urls, options.writeUrls === true),
  ];
  return { ok: findings.length === 0, findings, urls };
}

const samePath = (a: string, b: string): boolean => {
  try {
    return fs.realpathSync(a) === fs.realpathSync(b);
  } catch {
    return resolve(a) === resolve(b);
  }
};

if (process.argv[1] !== undefined && samePath(process.argv[1], fileURLToPath(import.meta.url))) {
  const result = runDocsCheck({
    repoRoot: resolve(SCRIPT_DIR, "..", "..", ".."),
    writeUrls: process.argv.includes("--write-urls"),
  });
  for (const f of result.findings)
    process.stderr.write(`${f.check}: ${f.file}:${String(f.line)}: ${f.message}\n`);
  if (!result.ok) process.exitCode = 1;
}
