import { execFileSync, spawnSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PACKAGE_ROOT, admitWithTelar, withScratchDir } from "./telar-bin.js";

const TSRS_BIN = join(PACKAGE_ROOT, "node_modules", ".bin", "tsrs");

describe("outside check (telar#123): consumer with no telar source checkout", () => {
  it("dist/ contains zero node:* imports (QuickJS-ready)", () => {
    const distDir = join(PACKAGE_ROOT, "dist");
    const jsFiles = readdirSync(distDir).filter((f) => f.endsWith(".js"));
    expect(jsFiles.length).toBeGreaterThan(0);
    for (const file of jsFiles) {
      const text = readFileSync(join(distDir, file), "utf8");
      expect(text).not.toMatch(/from\s+["']node:/);
      expect(text).not.toMatch(/require\s*\(/);
    }
  });

  it("packs telar tarball, passes tsrs (positive + negative) and real telar admission outside the repo", () => {
    withScratchDir("telar-outside-check-", (dir) => {
      const packOut = execFileSync("pnpm", ["pack", "--pack-destination", dir], {
        cwd: PACKAGE_ROOT,
        encoding: "utf8",
      }).trim();
      const tgzName = readdirSync(dir).find((f) => f.endsWith(".tgz"));
      expect(tgzName, `expected .tgz in ${dir}, got: ${packOut}`).toBeDefined();
      if (tgzName === undefined) return;
      const tgzPath = join(dir, tgzName);

      const consumerDir = join(dir, "consumer");
      writeFileSync(
        join(dir, "setup.mjs"),
        `import { mkdirSync, writeFileSync } from "node:fs";
mkdirSync(${JSON.stringify(consumerDir)}, { recursive: true });
writeFileSync(${JSON.stringify(join(consumerDir, "package.json"))}, JSON.stringify({
  name: "outside-consumer",
  private: true,
  type: "module",
  dependencies: { telar: ${JSON.stringify(`file:${tgzPath}`)} }
}, null, 2));`,
        "utf8",
      );
      execFileSync("node", [join(dir, "setup.mjs")], { cwd: dir });
      execFileSync("pnpm", ["install", "--offline", "--ignore-scripts"], {
        cwd: consumerDir,
        stdio: "pipe",
      });

      writeFileSync(
        join(consumerDir, "tsconfig.json"),
        JSON.stringify(
          {
            compilerOptions: {
              target: "ES2024",
              module: "NodeNext",
              moduleResolution: "NodeNext",
              lib: ["ES2024"],
              types: [],
              strict: true,
              exactOptionalPropertyTypes: true,
              noUncheckedIndexedAccess: true,
              noEmit: true,
              skipLibCheck: true,
            },
            include: ["spec.ts", "negative.ts"],
          },
          null,
          2,
        ),
        "utf8",
      );

      writeFileSync(
        join(consumerDir, "spec.ts"),
        `import {
  ack,
  answer,
  authorize,
  compile,
  contract,
  defineClass,
  emit,
  fields,
  guide,
  installation,
  message,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const owner = role("owner", { view: "all" });
const gov = defineClass("gov", { authorized: [owner] });
const reply = contract("reply", t.union({ Done: { summary: nonEmpty } }));
const noticePayload = contract("notice-payload", { title: nonEmpty });
const notice = message("done-notice", {
  payload: noticePayload,
  template: (p) => guide\`Finished \${p.title}\`,
  ack: ack.none(),
});
const taskFields = fields({ title: nonEmpty });

const task = protocol("task", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: taskFields,
  steps: [
    step("finish", {
      from: "open",
      to: "done",
      needs: [answer(owner, reply, ["Done"]), authorize(gov)],
      then: [emit(notice, { to: owner, payload: { title: taskFields.title } })],
    }),
  ],
});

export const compiled = compile(
  installation({
    name: "outside-demo",
    governedBy: gov,
    roles: [owner],
    classes: [gov],
    root: task,
    protocols: [task],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);
`,
        "utf8",
      );

      writeFileSync(
        join(consumerDir, "negative.ts"),
        `import { answer, contract, fields, protocol, role, step, t } from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const owner = role("owner", { view: "all" });
const reply = contract("reply", t.union({ Done: { summary: nonEmpty } }));
const taskFields = fields({ title: nonEmpty });

// @ts-expect-error bad variant name
answer(owner, reply, ["Typo"]);

protocol("bad", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: taskFields,
  // @ts-expect-error bad state name
  steps: [step("x", { from: "open", to: "missing" })],
});
`,
        "utf8",
      );

      // 1. Typecheck consumer (positive + negative) with tsrs and zero telar source present
      execFileSync(TSRS_BIN, ["--noEmit", "-p", join(consumerDir, "tsconfig.json")], {
        cwd: consumerDir,
        stdio: "pipe",
      });

      // 2. Execute consumer TS directly in Node to emit telar.spec/1 JSON
      const specJson = execFileSync(
        "node",
        [
          "--input-type=module",
          "-e",
          `import { compiled } from ${JSON.stringify(join(consumerDir, "spec.ts"))}; process.stdout.write(JSON.stringify(compiled));`,
        ],
        { cwd: consumerDir, encoding: "utf8" },
      );
      // 3. Admit the emitted spec as an installation's spec and read the host view
      const shown = admitWithTelar(JSON.parse(specJson)).showJson;
      expect(JSON.parse(shown)).toMatchObject({ format: "telar.show/1" });

      // 4. The consumer has no rolldown, so telar-module refuses with the install fix
      const manifest: unknown = JSON.parse(
        readFileSync(join(PACKAGE_ROOT, "package.json"), "utf8"),
      );
      expect(manifest).toHaveProperty("peerDependencies.rolldown", "^1.3.4");
      const bin = join(consumerDir, "node_modules", "telar", "dist", "node", "telar-module.js");
      const refused = spawnSync("node", [bin, join(consumerDir, "spec.ts")], {
        cwd: consumerDir,
        encoding: "utf8",
      });
      expect(refused.status).toBe(1);
      expect(refused.stderr).toContain("TELAR_MODULE_NO_ROLLDOWN");
      expect(refused.stderr).toContain("pnpm add -D rolldown@^1.3.4");
    });
  });
});
