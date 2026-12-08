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
    "crates/telar-cli/src/cli/lib/args.rs":
      'pub(super) enum Verb {\n    #[command(about = "init")]\n    Init {\n        installation: String,\n    },\n}\n',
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

function redirectsFixture(root: string, extra: Readonly<Record<string, string>> = {}): void {
  writeFiles(root, {
    "docs/README.md": "# Overview\n\nStart in [learn](learn/concepts.md#roles).\n",
    "docs/learn/concepts.md": "# Roles\n\nOverview.\n",
    "docs/guides/run.md": "# Run Setup\n\nGuide.\n",
    ...extra,
  });
  expect(runDocsCheck({ repoRoot: root, writeUrls: true }).ok).toBe(true);
}

describe("docs-check", () => {
  it("slugifies GitHub headings preserving underscores and passes a clean fixture with case-only pairs", () => {
    expect(slugifyHeading("`telar init`")).toBe("telar-init");
    expect(slugifyHeading("Quick start & setup (v2)")).toBe("quick-start--setup-v2");
    expect(slugifyHeading("SDK_STAMP")).toBe("sdk_stamp");
    expect(slugifyHeading("`GIT_WORKSPACE_GRANT`")).toBe("git_workspace_grant");
    withScratchDir("telar-docs-clean-", (dir) => {
      baseFixture(dir, {
        "docs/guides/run.md":
          "# `SDK_STAMP`\n\n## `SDK_STAMP`\n\n## `SDK_STAMP`\n\nSee [first](#sdk_stamp), [second](#sdk_stamp-1), [third](#sdk_stamp-2), and [`telar-module`](../reference/cli.md#telar-module).\n",
      });
      expect(runDocsCheck({ repoRoot: dir }).findings).toEqual([]);
      writeFiles(dir, {
        "docs/guides/run.md":
          "# `SDK_STAMP`\n\nSee [wrong](#sdkstamp) and [`telar-module`](../reference/cli.md#telar-module).\n",
      });
      expect(hasMsg(byCheck(dir, "links"), 'broken anchor "#sdkstamp"', 3)).toBe(true);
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
        "docs/guides/run.md":
          'Call `role("worker")` and wrong [`role("a)b")`](../reference/types.md#role), plus [`telar-module`](../reference/cli.md#telar-module).\n',
        "docs/reference/types.md":
          "# Types\n\n### `Role`\n\nSee [Roles][r].\n\n[r]: ../learn/concepts.md#roles-telar-init\n",
      });
      const xrCalls = byCheck(dir, "cross-links");
      expect(hasMsg(xrCalls, "unlinked `role`", 1)).toBe(true);
      expect(hasMsg(xrCalls, "`role` links to ../reference/types.md#role", 1)).toBe(true);
      expect(
        xrCalls.some(
          (f) => f.file === "docs/learn/concepts.md" || f.file === "docs/reference/types.md",
        ),
      ).toBe(false);

      writeFiles(dir, {
        "docs/guides/run.md":
          'Call [`role("worker")`](../reference/spec.md#role) and [`telar-module`](../reference/cli.md#telar-module).\n',
      });
      expect(byCheck(dir, "cross-links").filter((f) => f.file === "docs/guides/run.md")).toEqual(
        [],
      );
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

  it("ignores backslash-escaped reference links and writes compact one-page-per-line urls.json", () => {
    withScratchDir("telar-docs-esc-compact-", (dir) => {
      baseFixture(dir, {
        "docs/guides/run.md":
          "# Run\n\n## Second\n\nLiteral \\[label][key], [label]\\[key], [label\\][key], \\[`x`][y], and [`telar-module`](../reference/cli.md#telar-module).\n\nTrailing [label][key\\].\n",
      });
      expect(byCheck(dir, "links")).toEqual([]);
      const urlsText = readFileSync(join(dir, "docs", "urls.json"), "utf8");
      const lines = urlsText.trimEnd().split("\n");
      expect(lines[0]).toBe("{");
      expect(lines.at(-1)).toBe("}");
      expect(lines).toContain('  "docs/guides/run.md": ["run", "second"],');
      expect(runDocsCheck({ repoRoot: dir, writeUrls: true }).ok).toBe(true);
      expect(readFileSync(join(dir, "docs", "urls.json"), "utf8")).toBe(urlsText);

      writeFiles(dir, {
        "docs/guides/run.md":
          "# Run\n\nEscaped backslash \\\\[real][missing-key] and [`telar-module`](../reference/cli.md#telar-module).\n",
      });
      expect(hasMsg(byCheck(dir, "links"), 'unresolved reference link "[missing-key]"', 3)).toBe(
        true,
      );
    });
  });

  it("checks URL manifest, writeUrls removal guard, removed-page anchors, and dangling redirects", () => {
    withScratchDir("telar-docs-redir-", (dir) => {
      redirectsFixture(dir);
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
      writeFiles(dir, { "docs/redirects.json": "{}" });
      const dropped = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(dropped.ok).toBe(false);
      expect(hasMsg(dropped.findings, 'retired page "docs/guides/run.md"')).toBe(true);
      writeFiles(dir, {
        "docs/redirects.json":
          '{"docs/guides/run.md":"docs/README.md#overview","docs/guides/run.md#run-setup":"docs/README.md#overview"}',
        "docs/learn/concepts.md": "# Renamed\n",
      });
      expect(hasMsg(byCheck(dir, "redirects"), "retired anchor")).toBe(true);
      writeFiles(dir, { "docs/learn/concepts.md": '# Renamed\n\n<a id="roles"></a>\n' });
      const alias = byCheck(dir, "redirects");
      expect(hasMsg(alias, "retired anchor")).toBe(false);
      expect(hasMsg(alias, "unrecorded anchor")).toBe(true);
    });
  });

  it("checks list-indented and blockquote code fences at exact file:line", () => {
    withScratchDir("telar-docs-nested-fences-", (dir) => {
      baseFixture(dir);
      writeFiles(dir, {
        "docs/learn/concepts.md":
          '# Roles\n\n1. Valid:\n\n   ```ts\n   import { role } from "telar/spec";\n   const ok = role("worker");\n   void ok;\n   ```\n\n2. Broken:\n\n   ```ts\n   import { role } from "telar/spec";\n   const bad: number = role("worker");\n   void bad;\n   ```\n\n   ```\n   untagged\n   ```\n\n   ```javascript\n   const x = 1;\n   ```\n\n> ```ts\n> const q: number = "bad";\n> void q;\n> ```\n',
      });
      const ex = byCheck(dir, "examples");
      expect(hasMsg(ex, "TS2322", 15)).toBe(true);
      expect(hasMsg(ex, "untagged", 19)).toBe(true);
      expect(hasMsg(ex, 'unsupported code fence tag "javascript"', 23)).toBe(true);
      expect(hasMsg(ex, "TS2322", 28)).toBe(true);

      writeFiles(dir, {
        "docs/learn/concepts.md":
          '# Roles\n\n1. Clean:\n\n   ```ts\n   import { role } from "telar/spec";\n   const ok = role("worker");\n   void ok;\n   ```\n',
      });
      expect(byCheck(dir, "examples")).toEqual([]);
    });
  });

  it("checks multi-line links, reference links, and inline-code spans at exact file:line", () => {
    withScratchDir("telar-docs-multiline-", (dir) => {
      baseFixture(dir);
      writeFiles(dir, {
        "docs/learn/concepts.md":
          "# Roles\n\nRun `telar\ninit` and see [\n`Role`\n](../reference/spec.md#role).\n\nBad [multi\ntarget](docs/missing.md) and [multi\nanchor](\n  ../README.md#nope\n).\n\nRef [multi\nref][bad\nref] and [undef\nlabel][missing\ndef].\n\n[bad\nref]: ../README.md#missing\n",
      });
      const xr = byCheck(dir, "cross-links");
      expect(hasMsg(xr, "unlinked `telar init`", 3)).toBe(true);
      expect(hasMsg(xr, "`Role` links to ../reference/spec.md#role", 5)).toBe(true);
      const links = byCheck(dir, "links");
      expect(hasMsg(links, 'broken link target "docs/missing.md"', 8)).toBe(true);
      expect(hasMsg(links, 'broken anchor "#nope"', 9)).toBe(true);
      expect(hasMsg(links, 'broken anchor "#missing"', 14)).toBe(true);
      expect(hasMsg(links, 'unresolved reference link "[missing def]"', 16)).toBe(true);

      writeFiles(dir, {
        "docs/learn/concepts.md":
          "# Roles\n\nRun [`telar\ninit`](\n  ../reference/cli.md#telar-init\n) and [\n`Role`\n][role\nref].\n\n[role\nref]: ../reference/types.md#role\n",
      });
      expect(byCheck(dir, "cross-links")).toEqual([]);
      expect(byCheck(dir, "links")).toEqual([]);
    });
  });

  it("requires rendered <a id> alias on surviving page and preserves append-only redirects baseline", () => {
    withScratchDir("telar-docs-alias-baseline-", (dir) => {
      redirectsFixture(dir, {
        "docs/redirects.json": '{"docs/how-to/old.md":"docs/guides/run.md"}',
      });
      const urlsFile = join(dir, "docs", "urls.json");
      const redirFile = join(dir, "docs", "redirects.json");

      expect(JSON.parse(readFileSync(urlsFile, "utf8"))).toMatchObject({
        "docs/how-to/old.md": [],
      });

      const missingAlias =
        'retired anchor "docs/guides/run.md#run-setup" on surviving page lacks rendered <a id="run-setup"> alias';
      writeFiles(dir, {
        "docs/guides/run.md": "# Run Now\n",
        "docs/redirects.json":
          '{"docs/how-to/old.md":"docs/guides/run.md","docs/guides/run.md#run-setup":"docs/guides/run.md#run-now"}',
      });
      const noAlias = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(noAlias.ok).toBe(false);
      expect(hasMsg(noAlias.findings, missingAlias)).toBe(true);

      writeFiles(dir, {
        "docs/guides/run.md":
          '# Run Now\n\n<!-- <a id="run-setup"></a> -->\n<div><!-- <a id="hidden"></a> --><a id="live"></a></div>\n\nSee [old](#run-setup), [hidden](#hidden), and [live](#live).\n',
        "docs/redirects.json": '{"docs/how-to/old.md":"docs/guides/run.md"}',
      });
      const commented = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(commented.ok).toBe(false);
      expect(hasMsg(commented.findings, 'broken anchor "#run-setup"', 6)).toBe(true);
      expect(hasMsg(commented.findings, 'broken anchor "#hidden"', 6)).toBe(true);
      expect(hasMsg(commented.findings, 'broken anchor "#live"')).toBe(false);
      expect(hasMsg(commented.findings, missingAlias)).toBe(true);

      const withFrag =
        '{"docs/how-to/old.md":"docs/guides/run.md","docs/gone.md#legacy":"docs/README.md#overview"}';
      writeFiles(dir, {
        "docs/guides/run.md": '# Run Now\n\n<a id="run-setup"></a>\n\nSee [old](#run-setup).\n',
        "docs/redirects.json": withFrag,
      });
      expect(runDocsCheck({ repoRoot: dir, writeUrls: true }).ok).toBe(true);
      expect(runDocsCheck({ repoRoot: dir }).findings).toEqual([]);
      expect(JSON.parse(readFileSync(urlsFile, "utf8"))).toMatchObject({
        "docs/gone.md#legacy": [],
      });
      expect(JSON.parse(readFileSync(redirFile, "utf8"))).toEqual(JSON.parse(withFrag));

      writeFiles(dir, { "docs/redirects.json": '{"docs/how-to/old.md":"docs/guides/run.md"}' });
      const droppedFrag = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(droppedFrag.ok).toBe(false);
      expect(
        hasMsg(droppedFrag.findings, 'retired anchor "docs/gone.md#legacy" lacks redirect'),
      ).toBe(true);

      writeFiles(dir, { "docs/redirects.json": "{}" });
      const dropped = runDocsCheck({ repoRoot: dir, writeUrls: true });
      expect(dropped.ok).toBe(false);
      expect(hasMsg(dropped.findings, 'retired page "docs/how-to/old.md" lacks redirect')).toBe(
        true,
      );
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
