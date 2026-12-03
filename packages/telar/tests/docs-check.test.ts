import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  type DocsCheckName,
  type DocsFinding,
  extractPackageExports,
  runDocsCheck,
  slugifyHeading,
} from "../scripts/docs-check.js";
import { REPO_ROOT, withScratchDir } from "./telar-bin.js";

function writeFiles(root: string, files: Readonly<Record<string, string>>): void {
  for (const [rel, content] of Object.entries(files)) {
    const abs = join(root, rel);
    mkdirSync(dirname(abs), { recursive: true });
    writeFileSync(abs, content, "utf8");
  }
}

const byCheck = (dir: string, check: DocsCheckName): readonly DocsFinding[] =>
  runDocsCheck({ repoRoot: dir }).findings.filter((f) => f.check === check);
const hasMsg = (findings: readonly DocsFinding[], sub: string, line?: number): boolean =>
  findings.some((f) => f.message.includes(sub) && (line === undefined || f.line === line));

const FIXTURE_PKG =
  '{"name":"@aitoroses/telar","type":"module","bin":{"telar-module":"./dist/node/telar-module.js"},"exports":{"./spec":{"types":"./dist/spec.d.ts","import":"./dist/spec.js"}}}';
const FIXTURE_TSCONFIG =
  '{"compilerOptions":{"target":"ES2024","module":"NodeNext","moduleResolution":"NodeNext","strict":true,"declaration":true,"rootDir":"src","outDir":"dist"},"include":["src/**/*.ts"]}';
const CONCEPTS_MD =
  '# Roles\n\nUse [`role`](../reference/spec.md#role) to create [`Role`](../reference/types.md#role) via [`telar init`](../reference/cli.md#telar-init).\n\n```ts\n// fold-start\nimport { role } from "telar/spec";\n// fold-end\nconst worker = role("worker");\nvoid worker;\n```\n\n```sh\ntelar init ./mod.mjs\n```\n';

function baseFixture(root: string, extra: Readonly<Record<string, string>> = {}): void {
  writeFiles(root, {
    "packages/telar/package.json": FIXTURE_PKG,
    "packages/telar/tsconfig.build.json": FIXTURE_TSCONFIG,
    "packages/telar/src/spec.ts":
      "export interface Role { readonly name: string; }\nexport function role(name: string): Role { return { name }; }\n",
    "crates/telar-cli/src/cli/lib/mod.rs":
      'const HELP: &str = "usage: telar <verb>\n\n  init <installation>  init\n  --version            ver";\n',
    "README.md": "See [docs](docs/README.md#overview) and [web](https://example.com).\n",
    "packages/telar/README.md": "See [spec](../../docs/reference/spec.md#role).\n",
    "docs/README.md": "# Overview\n\nStart in [learn](learn/concepts.md#roles).\n",
    "docs/learn/concepts.md": CONCEPTS_MD,
    "docs/guides/run.md": "Run [`telar-module`](../reference/cli.md#telar-module).\n",
    "docs/reference/spec.md":
      "# Spec API\n\n## Functions\n\n### `role`\n\nSee [Roles](../learn/concepts.md#roles).\n",
    "docs/reference/types.md":
      "# Types\n\n### `Role`\n\nSee [Roles](../learn/concepts.md#roles).\n",
    "docs/reference/cli.md":
      "# CLI\n\n### `telar init`\n\nSee [Roles](../learn/concepts.md#roles).\n\n### `telar-module`\n\nSee [Roles](../learn/concepts.md#roles).\n",
    ...extra,
  });
  expect(runDocsCheck({ repoRoot: root, writeUrls: true }).ok).toBe(true);
}

describe("docs-check", () => {
  it("slugifies GitHub headings and passes a clean fixture with case-only pairs", () => {
    expect(slugifyHeading("`telar init`")).toBe("telar-init");
    expect(slugifyHeading("Quick start & setup (v2)")).toBe("quick-start--setup-v2");
    withScratchDir("telar-docs-clean-", (dir) => {
      baseFixture(dir);
      expect(runDocsCheck({ repoRoot: dir }).findings).toEqual([]);
    });
  });

  it("checks TypeScript examples, folds, untagged/unsupported fences, and ADR skips", () => {
    withScratchDir("telar-docs-ex-", (dir) => {
      baseFixture(dir, {
        "docs/adr/0001-skip.md": "# ADR\n\n```\nuntagged in adr\n```\n",
        "docs/design/skip.md": "# Design\n\n```ts\nconst bad: number = 'x';\n```\n",
      });
      expect(runDocsCheck({ repoRoot: dir }).ok).toBe(true);
      writeFiles(dir, {
        "docs/learn/concepts.md":
          '# Roles\n\n```\nuntagged\n```\n\n```javascript\nconst = ;\n```\n\n```ts\nimport { role } from "telar/spec";\nconst bad: number = role("worker");\nvoid bad;\n```\n',
      });
      const ex = byCheck(dir, "examples");
      expect(hasMsg(ex, "untagged", 3)).toBe(true);
      expect(hasMsg(ex, 'unsupported code fence tag "javascript"', 7)).toBe(true);
      expect(hasMsg(ex, "TS2322", 13)).toBe(true);
    });
  });

  it("checks bidirectional coverage, prose headings, duplicates, and rejects export *", () => {
    withScratchDir("telar-docs-cov-", (dir) => {
      baseFixture(dir);
      writeFiles(dir, {
        "docs/reference/spec.md":
          "# Spec API\n\n## Plain Heading\n\n### `staleExport`\n\nSee [Roles](../learn/concepts.md#roles).\n\n### `Role`\n\nSee [Roles](../learn/concepts.md#roles).\n",
      });
      const cov = byCheck(dir, "coverage");
      expect(hasMsg(cov, "missing Reference entry for `role`")).toBe(true);
      expect(hasMsg(cov, "stale Reference entry `staleExport`")).toBe(true);
      expect(hasMsg(cov, "duplicate `Role`")).toBe(true);
      expect(hasMsg(cov, "Plain Heading")).toBe(false);
      writeFiles(dir, {
        "packages/telar/src/inner.ts": "export const x = 1;\n",
        "packages/telar/src/spec.ts": 'export * from "./inner.js";\n',
      });
      expect(() => extractPackageExports(dir)).toThrow(/export \*/);
    });
  });

  it("checks cross-links including headings and Reference links to real Learn headings", () => {
    withScratchDir("telar-docs-xref-", (dir) => {
      baseFixture(dir);
      writeFiles(dir, {
        "docs/learn/concepts.md":
          '# Roles `telar init`\n\n<a id="alias-only"></a>\n\nUnlinked `role` and wrong [`Role`](../reference/spec.md#role).\n',
        "docs/reference/types.md":
          "# Types\n\n### `Role`\n\nSee [Concepts](../learn/concepts.md) and [Alias](../learn/concepts.md#alias-only).\n",
      });
      const xr = byCheck(dir, "cross-links");
      expect(hasMsg(xr, "unlinked `telar init`", 1)).toBe(true);
      expect(hasMsg(xr, "unlinked `role`", 5)).toBe(true);
      expect(hasMsg(xr, "`Role` links to", 5)).toBe(true);
      expect(
        hasMsg(
          xr.filter((f) => f.file === "docs/reference/types.md"),
          "Learn heading",
        ),
      ).toBe(true);

      writeFiles(dir, {
        "docs/learn/concepts.md": "# Roles [`telar init`](../reference/cli.md#telar-init)\n",
        "docs/reference/types.md":
          "# Types\n\n### `Role`\n\nSee [Roles][r].\n\n[r]: ../learn/concepts.md#roles-telar-init\n",
      });
      const xrOk = byCheck(dir, "cross-links");
      expect(
        xrOk.some(
          (f) => f.file === "docs/learn/concepts.md" || f.file === "docs/reference/types.md",
        ),
      ).toBe(false);
    });
  });

  it("checks internal inline and reference links, anchors, and source line anchors", () => {
    withScratchDir("telar-docs-links-", (dir) => {
      baseFixture(dir, {
        "docs/README.md":
          '# Overview\n\n<a id="legacy"></a>\n\nSee [ok](#legacy) and [src](../packages/telar/src/spec.ts#L1).\n',
        "README.md":
          "See [alias][a], [short], and [mail](mailto:a@b.com), unbalanced [x [y].\n\n[a]: docs/README.md#legacy\n[short]: docs/README.md#overview\n",
      });
      expect(runDocsCheck({ repoRoot: dir }).ok).toBe(true);
      writeFiles(dir, {
        "README.md":
          "Bad [file](docs/missing.md), [anchor](docs/README.md#nope), [src](packages/telar/src/spec.ts#bad).\nRef [broken][ref], [bad-a][ref2], [undef][missing-def].\n\n[ref]: ./docs/missing.md#missing\n[ref2]: docs/README.md#nope\n",
      });
      const links = byCheck(dir, "links");
      expect(links.filter((f) => f.message.includes("broken link target")).length).toBe(2);
      expect(links.filter((f) => f.message.includes('broken anchor "#nope"')).length).toBe(2);
      expect(hasMsg(links, 'broken anchor "#bad"')).toBe(true);
      expect(hasMsg(links, 'unresolved reference link "[missing-def]"')).toBe(true);
    });
  });

  it("checks URL manifest, writeUrls removal guard, removed-page anchors, and dangling redirects", () => {
    withScratchDir("telar-docs-redir-", (dir) => {
      baseFixture(dir, {
        "docs/guides/run.md":
          "# Run Setup\n\nRun [`telar-module`](../reference/cli.md#telar-module).\n",
      });
      const urlsFile = join(dir, "docs", "urls.json");
      rmSync(urlsFile);
      expect(byCheck(dir, "redirects").length).toBeGreaterThan(0);
      expect(runDocsCheck({ repoRoot: dir, writeUrls: true }).ok).toBe(true);
      const before = readFileSync(urlsFile, "utf8");
      expect(JSON.parse(before)).toMatchObject({
        "docs/learn/concepts.md": ["roles"],
        "docs/guides/run.md": ["run-setup"],
      });
      writeFiles(dir, { "docs/guides/extra.md": "# Extra\n" });
      expect(hasMsg(byCheck(dir, "redirects"), "unrecorded page")).toBe(true);
      rmSync(join(dir, "docs", "guides", "extra.md"));
      rmSync(join(dir, "docs", "guides", "run.md"));
      const blocked = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(blocked.ok).toBe(false);
      expect(hasMsg(blocked.findings, "retired page")).toBe(true);
      expect(readFileSync(urlsFile, "utf8")).toBe(before);
      writeFiles(dir, { "docs/redirects.json": '{"docs/guides/run.md":"docs/README.md"}' });
      const badAnchor = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(badAnchor.ok).toBe(false);
      expect(hasMsg(badAnchor.findings, 'retired anchor "docs/guides/run.md#run-setup"')).toBe(
        true,
      );
      expect(readFileSync(urlsFile, "utf8")).toBe(before);
      writeFiles(dir, {
        "docs/redirects.json":
          '{"docs/guides/run.md":"docs/README.md#overview","docs/guides/run.md#run-setup":"docs/README.md#overview"}',
      });
      expect(runDocsCheck({ repoRoot: dir, writeUrls: true }).ok).toBe(true);
      expect(byCheck(dir, "redirects")).toEqual([]);
      writeFiles(dir, { "docs/redirects.json": '{"docs/guides/run.md":"docs/README.md#missing"}' });
      expect(hasMsg(byCheck(dir, "redirects"), "dangling redirect")).toBe(true);
      writeFiles(dir, { "docs/redirects.json": "{}", "docs/learn/concepts.md": "# Renamed\n" });
      expect(hasMsg(byCheck(dir, "redirects"), "retired anchor")).toBe(true);
      writeFiles(dir, { "docs/learn/concepts.md": '# Renamed\n\n<a id="roles"></a>\n' });
      const alias = byCheck(dir, "redirects");
      expect(hasMsg(alias, "retired anchor")).toBe(false);
      expect(hasMsg(alias, "unrecorded anchor")).toBe(true);
    });
  });

  it("extracts real packages/telar exports across all 5 entry points via tsrs", () => {
    const extracted = extractPackageExports(REPO_ROOT);
    expect(Object.keys(extracted.entries)).toEqual([
      "./build",
      "./contract",
      "./scenario",
      "./spec",
      "./std",
    ]);
    expect(extracted.entries["./build"]).toEqual(["SDK_STAMP", "buildModule"]);
    expect(extracted.entries["./spec"]).toEqual(
      expect.arrayContaining(["defineInstallation", "role", "Role"]),
    );
    expect(extracted.entries["./std"]).toEqual(
      expect.arrayContaining(["gitWorkspace", "GitWorkspace"]),
    );
    expect(extracted.entries["./scenario"]).toContain("scenario");
    expect(extracted.entries["./contract"]).toContain("checkSource");
    expect(extracted.bins).toEqual(["telar-module"]);
    expect(extracted.all.length).toBeGreaterThan(500);
  });
});
