import { execFile } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { buildModule } from "../node/build.js";

const BIN = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "dist",
  "node",
  "telar-module.js",
);

describe("telar/build", () => {
  let dir = "";

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "telar-build-"));
    await writeFile(
      join(dir, "helper.ts"),
      "export const double = (n: number): number => n * 2;\n",
    );
  });

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  const entry = async (text: string): Promise<string> => {
    const path = join(dir, "entry.ts");
    await writeFile(path, text);
    return path;
  };

  it("bundles local imports and keeps the SDK specifiers external", async () => {
    const path = await entry(
      [
        'import { defineInstallation } from "telar/spec";',
        'import { ladder } from "telar/std";',
        'import { double } from "./helper.ts";',
        "export const four = double(2);",
        "export { defineInstallation, ladder };",
      ].join("\n"),
    );
    const code = await buildModule(path);
    expect(code).toMatch(/from\s*"telar\/spec"/);
    expect(code).toMatch(/from\s*"telar\/std"/);
    expect(code).not.toContain("helper");
    expect(code).not.toContain("\n\n");
  });

  it.each([
    ["node:fs", 'import { readFileSync } from "node:fs";\nexport const read = readFileSync;\n'],
    ["telar/contract", 'export { contract } from "telar/contract";\n'],
    ["effect", 'export const load = () => import("effect");\n'],
  ])("refuses a module that still imports %s", async (specifier, text) => {
    const path = await entry(text);
    await expect(buildModule(path)).rejects.toThrow(
      `imports ${specifier}; an installation module may import only telar/spec, telar/std, telar/scenario`,
    );
  });

  it("telar-module writes the same module to --out", async () => {
    const path = await entry(
      'import { double } from "./helper.ts";\nexport const four = double(2);\n',
    );
    const out = join(dir, "installation.mjs");
    await promisify(execFile)(process.execPath, [BIN, path, "--out", out]);
    expect(await readFile(out, "utf8")).toBe(await buildModule(path));
    await expect(promisify(execFile)(process.execPath, [BIN, "--out", out])).rejects.toMatchObject({
      code: 2,
      stderr: "usage: telar-module <entry> [--out <file>]\n",
    });
  });
});
