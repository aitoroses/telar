import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PACKAGE_ROOT, telarBinary, withScratchDir } from "./telar-bin.js";

const TSRS_BIN = join(PACKAGE_ROOT, "node_modules", ".bin", "tsrs");

describe("outside check (telar#124): telar/std consumer with no telar source checkout", () => {
  it("dist/std/ contains zero node:* imports (QuickJS-ready)", () => {
    const stdDir = join(PACKAGE_ROOT, "dist", "std");
    const jsFiles = readdirSync(stdDir).filter((f) => f.endsWith(".js"));
    expect(jsFiles.length).toBeGreaterThan(0);
    for (const file of jsFiles) {
      const text = readFileSync(join(stdDir, file), "utf8");
      expect(text).not.toMatch(/from\s+["']node:/);
      expect(text).not.toMatch(/require\s*\(/);
    }
  });

  it("consumes telar/spec and telar/std from packed tarball, passes tsrs, and admits via telar binary", () => {
    const bin = telarBinary();
    withScratchDir("telar-std-outside-", (dir) => {
      execFileSync("pnpm", ["pack", "--pack-destination", dir], {
        cwd: PACKAGE_ROOT,
        encoding: "utf8",
      });
      const tgzName = readdirSync(dir).find((f) => f.endsWith(".tgz"));
      expect(tgzName).toBeDefined();
      if (tgzName === undefined) return;
      const tgzPath = join(dir, tgzName);

      const consumerDir = join(dir, "consumer");
      writeFileSync(
        join(dir, "setup.mjs"),
        `import { mkdirSync, writeFileSync } from "node:fs";
mkdirSync(${JSON.stringify(consumerDir)}, { recursive: true });
writeFileSync(${JSON.stringify(join(consumerDir, "package.json"))}, JSON.stringify({
  name: "outside-std-consumer",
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
            include: ["spec.ts"],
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
  compile,
  contract,
  defineClass,
  fields,
  guide,
  installation,
  message,
  protocol,
  role,
  step,
  t,
} from "telar/spec";
import {
  HOUR_MS,
  choiceKind,
  defaultMissPolicy,
  judgmentOverrideProtocol,
  judgmentProtocol,
  ladder,
  missedAckProtocol,
  planProtocol,
  readingProtocol,
  stdBrief,
  verdictContract,
  withRungLabels,
} from "telar/std";

const owner = role("owner", { view: "all" });
const lead = role("lead", { view: "lineage" });
const reviewer = withRungLabels(role("reviewer", { view: "blind" }), ["cheap"]);
const architect = withRungLabels(role("architect", { view: "all" }), ["strong"]);
const gov = defineClass("gov", { authorized: [owner] });

const clarityLadder = ladder([{ role: reviewer, label: "cheap", threshold: 0.9 }], {
  role: architect,
  label: "strong",
});
const clarity = judgmentProtocol({
  question: "clarity",
  input: stdBrief,
  kind: choiceKind({ options: ["yes", "missing"] }),
  ...clarityLadder,
});
const clarityOverride = judgmentOverrideProtocol({
  question: "clarity",
  outcomes: clarity.outcomes,
  rungs: clarityLadder.rungs,
});
if (clarityOverride === undefined) throw new Error("expected override");

const missedAck = missedAckProtocol({ responsible: lead });
const askBriefPayload = contract("ask-brief-payload", { brief: stdBrief });
const askBrief = message("ask-brief", {
  payload: askBriefPayload,
  template: (p) => guide\`\${p.brief}\`,
  ack: ack.read({ within: 4 * HOUR_MS, onMiss: defaultMissPolicy(missedAck, lead) }),
});

const verdict = verdictContract("reading-verdict", ["Ready", "Reopen"], {
  note: t.string({ nonEmpty: true }),
});
const readingData = fields({
  head: t.string({ nonEmpty: true }),
  note: t.optional(t.string({ nonEmpty: true })),
});
const reading = readingProtocol({
  name: "reading",
  data: readingData,
  finalStates: ["ready", "reopen"],
  readers: [
    {
      role: reviewer,
      answerShape: verdict,
      recordFields: [readingData.note],
      verdictToState: { Ready: "ready", Reopen: "reopen" },
    },
  ],
});

const ticket = protocol("ticket", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({ title: t.string({ nonEmpty: true }) }),
  steps: [step("done", { from: "open", to: "done" })],
});
const plan = planProtocol({ name: "plan", planner: lead, itemProtocol: ticket });

export const compiled = compile(
  installation({
    name: "outside-std-demo",
    governedBy: gov,
    roles: [owner, lead, reviewer, architect],
    classes: [gov],
    root: plan,
    protocols: [plan, ticket, clarity.protocol, clarityOverride, missedAck, reading],
    messages: [askBrief],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);
`,
        "utf8",
      );

      execFileSync(TSRS_BIN, ["--noEmit", "-p", join(consumerDir, "tsconfig.json")], {
        cwd: consumerDir,
        stdio: "pipe",
      });

      const specJson = execFileSync(
        "node",
        [
          "--input-type=module",
          "-e",
          `import { compiled } from ${JSON.stringify(join(consumerDir, "spec.ts"))}; process.stdout.write(JSON.stringify(compiled));`,
        ],
        { cwd: consumerDir, encoding: "utf8" },
      );
      const specFile = join(consumerDir, "out.spec.json");
      const trailFile = join(consumerDir, "trail.sqlite");
      writeFileSync(specFile, specJson, "utf8");

      execFileSync(bin, ["apply", "--trail", trailFile, "--spec", specFile, "-"], {
        cwd: consumerDir,
        input: "[]",
        encoding: "utf8",
      });
      const shown = execFileSync(bin, ["show", "--trail", trailFile, "--json"], {
        cwd: consumerDir,
        encoding: "utf8",
      });
      expect(JSON.parse(shown)).toMatchObject({ format: "telar.show/1" });
    });
  });
});
