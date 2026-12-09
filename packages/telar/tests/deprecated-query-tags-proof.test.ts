import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const srcDir = join(import.meta.dirname, "..", "src");

function sources(dir: string): readonly { readonly file: string; readonly text: string }[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    return entry.name.endsWith(".ts") ? [{ file: path, text: readFileSync(path, "utf8") }] : [];
  });
}

const all = sources(srcDir);

function declarations(pattern: RegExp, only?: string): readonly string[] {
  return all
    .filter(({ file }) => only === undefined || file.endsWith(`/${only}`))
    .flatMap(({ text }) =>
      [...text.matchAll(pattern)].map((m) => text.slice(0, m.index).trimEnd()),
    );
}

function endsWithDeprecatedDoc(before: string): boolean {
  const close = before.lastIndexOf("*/");
  if (close < 0 || close !== before.length - 2) return false;
  const open = before.lastIndexOf("/**", close);
  return open >= 0 && /@deprecated\b/.test(before.slice(open, close));
}

const exported = [
  "defineQuery",
  "bindQuery",
  "decodeQueryRows",
  "checkQuery",
  "QueryError",
  "Query",
  "QueryFixture",
];

describe("the restored Query API is marked deprecated", () => {
  for (const name of exported) {
    it(`${name} is exported and every declaration carries @deprecated`, () => {
      const found = declarations(
        new RegExp(
          `^export (?:declare )?(?:abstract )?(?:function|class|interface|type|const) ${name}\\b`,
          "gm",
        ),
      );
      expect(found.length).toBeGreaterThan(0);
      expect(found.map(endsWithDeprecatedDoc)).not.toContain(false);
    });
  }

  it("DefineInstallationInput.queries carries @deprecated", () => {
    const found = declarations(/^ {2}readonly queries\??:/gm, "install.ts");
    expect(found.length).toBeGreaterThan(0);
    expect(found.some(endsWithDeprecatedDoc)).toBe(true);
  });

  it("TrailProof.query carries @deprecated", () => {
    const found = declarations(/^ {2}readonly query\??:/gm, "install.ts");
    expect(found.length).toBeGreaterThan(0);
    expect(found.some(endsWithDeprecatedDoc)).toBe(true);
  });

  it("the View API stays undeprecated", () => {
    const found = declarations(
      /^export (?:function|class|interface|type|const) (?:defineView|View|bindView|decodeViewRows|ViewError)\b/gm,
    );
    expect(found.length).toBeGreaterThan(0);
    expect(found.some(endsWithDeprecatedDoc)).toBe(false);
  });
});
