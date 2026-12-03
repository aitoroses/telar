import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { describe, expect, it } from "vitest";
import { extractPackageExports, runDocsCheck, slugifyHeading } from "../scripts/docs-check.js";
import { REPO_ROOT, withScratchDir } from "./telar-bin.js";

function writeFiles(root: string, files: Readonly<Record<string, string>>): void {
  for (const [rel, content] of Object.entries(files)) {
    const abs = join(root, rel);
    mkdirSync(dirname(abs), { recursive: true });
    writeFileSync(abs, content, "utf8");
  }
}

function baseFixture(root: string, extra: Readonly<Record<string, string>> = {}): void {
  writeFiles(root, {
    "packages/telar/package.json": JSON.stringify({
      name: "@aitoroses/telar",
      type: "module",
      bin: { "telar-module": "./dist/node/telar-module.js" },
      exports: { "./spec": { types: "./dist/spec.d.ts", import: "./dist/spec.js" } },
    }),
    "packages/telar/tsconfig.build.json": JSON.stringify({
      compilerOptions: {
        target: "ES2024",
        module: "NodeNext",
        moduleResolution: "NodeNext",
        strict: true,
        declaration: true,
        rootDir: "src",
        outDir: "dist",
      },
      include: ["src/**/*.ts"],
    }),
    "packages/telar/src/spec.ts":
      "export interface Role { readonly name: string; }\nexport function role(name: string): Role { return { name }; }\n",
    "crates/telar-cli/src/cli/lib/mod.rs":
      'const HELP: &str = "usage: telar <verb>\n\n  init <installation>  init\n  --version            ver";\n',
    "README.md": "See [docs](docs/README.md#overview) and [web](https://example.com).\n",
    "packages/telar/README.md": "See [spec](../../docs/reference/spec.md#role).\n",
    "docs/README.md": "# Overview\n\nStart in [learn](learn/concepts.md#roles).\n",
    "docs/learn/concepts.md": [
      "# Roles",
      "",
      "Use [`role`](../reference/spec.md#role) to create [`Role`](../reference/types.md#role) via [`telar init`](../reference/cli.md#telar-init).",
      "",
      "```ts",
      "// fold-start",
      'import { role } from "telar/spec";',
      "// fold-end",
      'const worker = role("worker");',
      "void worker;",
      "```",
      "",
      "```sh",
      "telar init ./mod.mjs",
      "```",
    ].join("\n"),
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

  it("checks TypeScript examples with line mapping, folds, untagged fences, and ADR skips", () => {
    withScratchDir("telar-docs-ex-", (dir) => {
      baseFixture(dir, {
        "docs/adr/0001-skip.md": "# ADR\n\n```\nuntagged in adr\n```\n",
        "docs/design/skip.md": "# Design\n\n```ts\nconst bad: number = 'x';\n```\n",
      });
      expect(runDocsCheck({ repoRoot: dir }).ok).toBe(true);

      writeFiles(dir, {
        "docs/learn/concepts.md": [
          "# Roles",
          "",
          "```",
          "untagged",
          "```",
          "",
          "```ts",
          'import { role } from "telar/spec";',
          'const bad: number = role("worker");',
          "void bad;",
          "```",
        ].join("\n"),
      });
      const ex = runDocsCheck({ repoRoot: dir }).findings.filter((f) => f.check === "examples");
      expect(ex.some((f) => f.line === 3 && f.message.includes("untagged"))).toBe(true);
      expect(ex.some((f) => f.line === 9 && f.message.includes("TS2322"))).toBe(true);
    });
  });

  it("checks bidirectional coverage, prose headings, duplicates, and rejects export *", () => {
    withScratchDir("telar-docs-cov-", (dir) => {
      baseFixture(dir);
      writeFiles(dir, {
        "docs/reference/spec.md":
          "# Spec API\n\n## Plain Heading\n\n### `staleExport`\n\nSee [Roles](../learn/concepts.md#roles).\n\n### `Role`\n\nSee [Roles](../learn/concepts.md#roles).\n",
      });
      const cov = runDocsCheck({ repoRoot: dir }).findings.filter((f) => f.check === "coverage");
      expect(cov.some((f) => f.message.includes("missing Reference entry for `role`"))).toBe(true);
      expect(cov.some((f) => f.message.includes("stale Reference entry `staleExport`"))).toBe(true);
      expect(cov.some((f) => f.message.includes("duplicate `Role`"))).toBe(true);
      expect(cov.some((f) => f.message.includes("Plain Heading"))).toBe(false);

      writeFiles(dir, {
        "packages/telar/src/inner.ts": "export const x = 1;\n",
        "packages/telar/src/spec.ts": 'export * from "./inner.js";\n',
      });
      expect(() => extractPackageExports(dir)).toThrow(/export \*/);
    });
  });

  it("checks cross-links from learn/guides to reference and reference back to learn", () => {
    withScratchDir("telar-docs-xref-", (dir) => {
      baseFixture(dir);
      writeFiles(dir, {
        "docs/learn/concepts.md":
          "# Roles `role`\n\nUnlinked `role` and wrong [`Role`](../reference/spec.md#role).\n",
        "docs/reference/types.md": "# Types\n\n### `Role`\n\nNo learn link.\n",
      });
      const xr = runDocsCheck({ repoRoot: dir }).findings.filter((f) => f.check === "cross-links");
      expect(xr.some((f) => f.line === 3 && f.message.includes("unlinked `role`"))).toBe(true);
      expect(xr.some((f) => f.line === 3 && f.message.includes("`Role` links to"))).toBe(true);
      expect(
        xr.some((f) => f.file === "docs/reference/types.md" && f.message.includes("../learn/")),
      ).toBe(true);
      expect(xr.some((f) => f.line === 1)).toBe(false);
    });
  });

  it("checks internal links, heading anchors, and <a id> aliases across docs and readmes", () => {
    withScratchDir("telar-docs-links-", (dir) => {
      baseFixture(dir, {
        "docs/README.md": '# Overview\n\n<a id="legacy"></a>\n\nSee [ok](#legacy).\n',
        "README.md": "See [alias](docs/README.md#legacy) and [mail](mailto:a@b.com).\n",
      });
      expect(runDocsCheck({ repoRoot: dir }).ok).toBe(true);

      writeFiles(dir, {
        "README.md": "Bad [file](docs/missing.md) and [anchor](docs/README.md#nope).\n",
      });
      const links = runDocsCheck({ repoRoot: dir }).findings.filter((f) => f.check === "links");
      expect(links.some((f) => f.message.includes("broken link target"))).toBe(true);
      expect(links.some((f) => f.message.includes('broken anchor "#nope"'))).toBe(true);
    });
  });

  it("checks URL manifest, retired pages/anchors, <a id> aliases, and dangling redirects", () => {
    withScratchDir("telar-docs-redir-", (dir) => {
      baseFixture(dir);
      rmSync(join(dir, "docs", "urls.json"));
      expect(runDocsCheck({ repoRoot: dir }).findings.some((f) => f.check === "redirects")).toBe(
        true,
      );

      expect(runDocsCheck({ repoRoot: dir, writeUrls: true }).ok).toBe(true);
      const manifest: unknown = JSON.parse(readFileSync(join(dir, "docs", "urls.json"), "utf8"));
      expect(manifest).toMatchObject({ "docs/learn/concepts.md": ["roles"] });

      writeFiles(dir, { "docs/guides/extra.md": "# Extra\n" });
      expect(
        runDocsCheck({ repoRoot: dir }).findings.some(
          (f) => f.check === "redirects" && f.message.includes("unrecorded page"),
        ),
      ).toBe(true);
      rmSync(join(dir, "docs", "guides", "extra.md"));

      rmSync(join(dir, "docs", "guides", "run.md"));
      expect(
        runDocsCheck({ repoRoot: dir }).findings.some(
          (f) => f.check === "redirects" && f.message.includes("retired page"),
        ),
      ).toBe(true);

      writeFiles(dir, {
        "docs/redirects.json": JSON.stringify({ "docs/guides/run.md": "docs/README.md#overview" }),
      });
      expect(
        runDocsCheck({ repoRoot: dir }).findings.filter((f) => f.check === "redirects"),
      ).toEqual([]);

      writeFiles(dir, {
        "docs/redirects.json": JSON.stringify({ "docs/guides/run.md": "docs/README.md#missing" }),
      });
      expect(
        runDocsCheck({ repoRoot: dir }).findings.some(
          (f) => f.check === "redirects" && f.message.includes("dangling redirect"),
        ),
      ).toBe(true);

      writeFiles(dir, {
        "docs/guides/run.md": "Run [`telar-module`](../reference/cli.md#telar-module).\n",
        "docs/redirects.json": JSON.stringify({}),
        "docs/learn/concepts.md": "# Renamed\n",
      });
      expect(
        runDocsCheck({ repoRoot: dir }).findings.some(
          (f) => f.check === "redirects" && f.message.includes("retired anchor"),
        ),
      ).toBe(true);

      writeFiles(dir, { "docs/learn/concepts.md": '# Renamed\n\n<a id="roles"></a>\n' });
      const aliasFindings = runDocsCheck({ repoRoot: dir }).findings.filter(
        (f) => f.check === "redirects",
      );
      expect(aliasFindings.some((f) => f.message.includes("retired anchor"))).toBe(false);
      expect(aliasFindings.some((f) => f.message.includes("unrecorded anchor"))).toBe(true);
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
    expect(extracted.entries["./spec"]).toContain("defineInstallation");
    expect(extracted.entries["./spec"]).toContain("role");
    expect(extracted.entries["./spec"]).toContain("Role");
    expect(extracted.entries["./std"]).toContain("gitWorkspace");
    expect(extracted.entries["./std"]).toContain("GitWorkspace");
    expect(extracted.entries["./scenario"]).toContain("scenario");
    expect(extracted.entries["./contract"]).toContain("checkSource");
    expect(extracted.bins).toEqual(["telar-module"]);
    expect(extracted.all.length).toBeGreaterThan(500);
  });
});
