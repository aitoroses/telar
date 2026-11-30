import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  CaseStoryRow,
  CasesRow,
  answer,
  compile,
  contract,
  decodeQueryRows,
  defineClass,
  installation,
  protocol,
  role,
  step,
  t,
} from "../src/spec.js";
import { telarBinary, withScratchDir } from "./telar-bin.js";

const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const decision = contract("decision", { ok: t.boolean() });
const request = protocol("request", {
  data: { title: t.string({ nonEmpty: true }) },
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("decide", { from: "open", to: "done", needs: [answer(reviewer, decision)] })],
});

const spec = compile(
  installation({
    name: "demo",
    governedBy: ops,
    roles: [reviewer],
    classes: [ops],
    root: request,
    protocols: [request],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);

const INSTALL_MJS = `const spec = ${JSON.stringify(spec)};
export const demo = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "demo", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  if (frame.point === "install:admit") return { type: "answer", id: frame.id, value: [] };
  if (frame.point === "install:spec") return { type: "answer", id: frame.id, value: spec };
  if (frame.point === "install:pack") return { type: "answer", id: frame.id, value: [] };
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
`;

function parseQueryOutput(raw: string): { readonly query: string; readonly rows: unknown } {
  const parsed: unknown = JSON.parse(raw);
  if (
    typeof parsed !== "object" ||
    parsed === null ||
    !("query" in parsed) ||
    !("rows" in parsed) ||
    typeof parsed.query !== "string"
  ) {
    throw new Error(`unexpected query output: ${raw}`);
  }
  return { query: parsed.query, rows: parsed.rows };
}

describe("std query row schemas", () => {
  it("decodes telar query cases and telar query case-story output with CasesRow and CaseStoryRow", () => {
    const bin = telarBinary();
    withScratchDir("telar-std-query-rows-", (dir) => {
      writeFileSync(join(dir, "installation.mjs"), INSTALL_MJS, "utf8");
      const env = {
        ...process.env,
        XDG_CONFIG_HOME: join(dir, "xdg-config"),
        XDG_DATA_HOME: join(dir, "xdg-data"),
        XDG_STATE_HOME: join(dir, "xdg-state"),
      };
      execFileSync(bin, ["init", "./installation.mjs"], { cwd: dir, env, stdio: "pipe" });
      writeFileSync(
        join(dir, "telar.config.ts"),
        `import { demo as installation } from "./installation.mjs";
export default installation.config({
  name: "demo",
  initialCases: [{ kind: "open", protocol: "request", data: { title: "Ship v1" } }],
  seating: { roles: { reviewer: { manual: true } } },
});
`,
        "utf8",
      );
      execFileSync(bin, ["host", "--once"], { cwd: dir, env, stdio: "pipe" });

      const casesObj = parseQueryOutput(
        execFileSync(bin, ["query", "cases"], { cwd: dir, env, encoding: "utf8" }),
      );
      expect(casesObj.query).toBe("cases");
      const cases = decodeQueryRows(
        { name: "cases", args: {}, sql: "SELECT 1", row: CasesRow },
        casesObj.rows,
      );
      expect(cases).toHaveLength(1);
      expect(cases[0]).toMatchObject({
        case: "c-000001",
        protocol: "request",
        state: "open",
        phase: "open",
        parent: null,
        waitingOn: ["reviewer"],
      });

      const storyObj = parseQueryOutput(
        execFileSync(bin, ["query", "case-story", "c-000001"], {
          cwd: dir,
          env,
          encoding: "utf8",
        }),
      );
      expect(storyObj.query).toBe("case-story");
      const story = decodeQueryRows(
        { name: "case-story", args: {}, sql: "SELECT 1", row: CaseStoryRow },
        storyObj.rows,
      );
      expect(story).toHaveLength(1);
      expect(story[0]).toMatchObject({
        seq: 1,
        id: "f-000001",
        kind: "case-opened",
        who: "engine",
      });
    });
  });

  it("rejects malformed CasesRow and CaseStoryRow values", () => {
    const badCase = CasesRow["~standard"].validate({
      case: "c-000001",
      protocol: "request",
      state: "open",
      phase: "bogus",
      parent: null,
      enteredAt: 1,
      timeInStateMs: -1,
      waitingOn: [""],
      extra: true,
    });
    expect("issues" in badCase && badCase.issues !== undefined).toBe(true);

    const badStory = CaseStoryRow["~standard"].validate({
      seq: 0,
      id: "",
      when: 1.5,
      kind: "case-opened",
      who: "engine",
      what: "opened",
      why: "open",
    });
    expect("issues" in badStory && badStory.issues !== undefined).toBe(true);
  });
});
