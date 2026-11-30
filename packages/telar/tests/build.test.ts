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
    const manifest: unknown = JSON.parse(
      await readFile(join(dirname(fileURLToPath(import.meta.url)), "..", "package.json"), "utf8"),
    );
    expect(manifest).toHaveProperty("name", "@aitoroses/telar");
    const version =
      typeof manifest === "object" && manifest !== null && "version" in manifest
        ? String(manifest.version)
        : "";
    expect(code.split("\n")[0]).toBe(`// telar-sdk @aitoroses/telar@${version}`);
    expect(code).toMatch(/from\s*"telar\/spec"/);
    expect(code).toMatch(/from\s*"telar\/std"/);
    expect(code).not.toContain("helper");
    expect(code).not.toContain("\n\n");
  });

  it("drops a Node import that only an unused export needs", async () => {
    await writeFile(
      join(dir, "tools.ts"),
      'import { readFileSync } from "node:fs";\nexport const read = readFileSync;\nexport const triple = (n: number): number => n * 3;\n',
    );
    const path = await entry(
      'import { triple } from "./tools.ts";\nexport const six = triple(2);\n',
    );
    expect(await buildModule(path)).not.toContain("node:fs");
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
