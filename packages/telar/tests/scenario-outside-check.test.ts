import { execFileSync } from "node:child_process";
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PACKAGE_ROOT, telarBinary, withScratchDir } from "./telar-bin.js";

function collectDistJs(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...collectDistJs(full));
    } else if (entry.isFile() && entry.name.endsWith(".js")) {
      out.push(full);
    }
  }
  return out;
}

describe("telar/scenario outside check (interim pnpm-pack tarball)", () => {
  it("ships zero node:* imports in dist/scenario", () => {
    const scenarioFiles = [
      join(PACKAGE_ROOT, "dist", "scenario.js"),
      ...collectDistJs(join(PACKAGE_ROOT, "dist", "scenario")),
    ];
    expect(scenarioFiles.length).toBeGreaterThan(1);
    for (const file of scenarioFiles) {
      const text = readFileSync(file, "utf8");
      expect(text).not.toMatch(/["']node:/);
    }
  });

  it("compiles a scenario in an isolated consumer, checks with tsrs, runs and replays on telar", () => {
    const bin = telarBinary();
    const tsrsBin = join(PACKAGE_ROOT, "node_modules", ".bin", "tsrs");

    withScratchDir("telar-scenario-outside-", (dir) => {
      const packOut = execFileSync("pnpm", ["pack", "--pack-destination", dir], {
        cwd: PACKAGE_ROOT,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      })
        .trim()
        .split("\n")
        .at(-1);
      if (packOut === undefined || packOut.length === 0) {
        throw new Error("pnpm pack did not print a tarball path");
      }

      const consumerDir = join(dir, "consumer");
      mkdirSync(join(consumerDir, "node_modules", "telar"), { recursive: true });
      execFileSync(
        "tar",
        ["-xzf", packOut, "--strip-components=1", "-C", join(consumerDir, "node_modules", "telar")],
        {
          cwd: dir,
          stdio: ["ignore", "pipe", "pipe"],
        },
      );

      writeFileSync(
        join(consumerDir, "package.json"),
        JSON.stringify({ name: "scenario-consumer", private: true, type: "module" }, null, 2),
        "utf8",
      );
      writeFileSync(
        join(consumerDir, "tsconfig.json"),
        JSON.stringify(
          {
            compilerOptions: {
              target: "ES2024",
              module: "NodeNext",
              moduleResolution: "NodeNext",
              strict: true,
              exactOptionalPropertyTypes: true,
              noUncheckedIndexedAccess: true,
              noEmit: true,
              types: [],
            },
            include: ["main.ts"],
          },
          null,
          2,
        ),
        "utf8",
      );

      writeFileSync(
        join(consumerDir, "main.ts"),
        `import {
  answer,
  contract,
  defineClass,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";
import { choiceKind, judgmentProtocol, ladder, withRungLabels } from "telar/std";
import { scenario } from "telar/scenario";

const reviewerBase = role("reviewer", { view: "blind" });
const userBase = role("user", { view: "all" });
const policy = ladder([{ role: reviewerBase, label: "cheap", threshold: 0.9 }], {
  role: userBase,
  label: "user",
});
const shipIt = judgmentProtocol({
  question: "ship-it",
  questionVersion: "1",
  input: t.struct({ title: t.string({ nonEmpty: true }) }),
  kind: choiceKind({ options: ["yes", "no"] }),
  rungs: policy.rungs,
  policy: policy.policy,
});

const reviewer = withRungLabels(reviewerBase, ["cheap"]);
const user = withRungLabels(userBase, ["user"]);
const ops = defineClass("ops", { authorized: [user] });

const noteShape = contract("note-shape", { text: t.string({ nonEmpty: true }) });
const noteFields = fields({ topic: t.string({ nonEmpty: true }) });
const noteProto = protocol("note", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: noteFields,
  steps: [step("finish", { from: "open", to: "done", needs: [answer(user, noteShape)] })],
});

const inst = installation({
  name: "outside-scenario-demo",
  governedBy: ops,
  roles: [reviewer, user],
  classes: [ops],
  root: shipIt.protocol,
  protocols: [shipIt.protocol, noteProto],
  roster: { seating: {}, caps: {}, grants: {} },
});

export const sc = scenario({
  id: "outside/ship-it-settles",
  title: "isolated consumer compiles and runs a judgment scenario",
  stories: ["story-33"],
  spec: inst,
  world: { clockStart: "2026-01-01T00:00:00Z" },
})
  .open("$j", {
    protocol: shipIt.protocol,
    data: {
      question: "ship-it",
      questionVersion: "1",
      outcomes: ["yes", "no"],
      input: { title: "outside-check" },
    },
  })
  .bindSeat("$cheap", { binding: "case", role: reviewer, case: "$j", labels: { rung: "cheap" } })
  .answer(
    {
      case: "$j",
      seat: "$cheap",
      payload: { option: "yes", probability: 0.95, cost: 0.001, rationale: "Looks good" },
    },
    {
      expect: {
        states: { $j: "settled-yes" },
        phases: { $j: "closed" },
        data: { $j: { settled: "yes", settledRungIndex: 0 } },
      },
    },
  )
  .build();
`,
        "utf8",
      );

      execFileSync(tsrsBin, ["--noEmit", "-p", join(consumerDir, "tsconfig.json")], {
        cwd: consumerDir,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });

      const scenarioJson = execFileSync(
        process.execPath,
        [
          "--input-type=module",
          "-e",
          'import { sc } from "./main.ts"; process.stdout.write(JSON.stringify(sc));',
        ],
        {
          cwd: consumerDir,
          encoding: "utf8",
          stdio: ["ignore", "pipe", "pipe"],
        },
      );

      const scenarioFile = join(dir, "outside.scenario.json");
      const trailFile = join(dir, "outside.sqlite");
      writeFileSync(scenarioFile, scenarioJson, "utf8");

      execFileSync(bin, ["check", "scenario", scenarioFile], {
        cwd: dir,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      const runOut = execFileSync(bin, ["scenario", "run", "--trail", trailFile, scenarioFile], {
        cwd: dir,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      expect(runOut.toLowerCase()).toContain("replay");

      execFileSync(bin, ["scenario", "replay", trailFile], {
        cwd: dir,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
    });
  });
});
