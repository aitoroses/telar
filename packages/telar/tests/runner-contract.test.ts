import { execFileSync } from "node:child_process";
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { checkRunner } from "../src/contract.js";
import {
  RUNNER_ALREADY_ENDED,
  RunnerError,
  defineRunner,
  evidenceProblems,
  fakeFiles,
  fakeRead,
  workEvidenceProblems,
  type RunnerReport,
  type RunnerWork,
  type StandardSchema,
  type WorldPowers,
} from "../src/spec.js";
import { CLAUDE_CODE_RUNNER_ID, claudeCodeRunner } from "../src/std.js";
import { telarBinary, withScratchDir } from "./telar-bin.js";

const fakeOptions: StandardSchema<{ readonly model?: string }> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate(raw) {
      if (raw === undefined) return { value: {} };
      if (typeof raw !== "object" || raw === null || Array.isArray(raw))
        return { issues: [{ message: "must be object" }] };
      const out: { model?: string } = {};
      for (const [k, v] of Object.entries(raw)) {
        if (k !== "model") return { issues: [{ path: [k], message: `unknown ${k}` }] };
        if (typeof v !== "string" || !v) return { issues: [{ path: [k], message: "empty model" }] };
        out.model = v;
      }
      return { value: out };
    },
  },
};

const WORK = [
  {
    id: "w-1",
    startedAt: "2026-11-30T10:00:00Z",
    endedAt: "2026-11-30T10:00:02Z",
    evidence: { readings: { usd: 0.05 } },
  },
] as const;

const OK_POWERS: WorldPowers = {
  files: fakeFiles(),
  read: fakeRead(),
  roots: {},
  process: (req) => ({
    exitCode: 0,
    stdout: req.args?.[0] === "spawn" ? "thread-1" : "{}",
    stderr: "",
    startedAt: "2026-11-30T10:00:00Z",
    endedAt: "2026-11-30T10:00:02Z",
  }),
  network: () => {
    throw new Error("unexpected network call");
  },
};

function makeJsFakeRunner() {
  let phase: "working" | "work" | "ended" = "working";
  const endedRefs: string[] = [];
  const runner = defineRunner({
    id: "acme/runner/fake/1",
    options: fakeOptions,
    wake({ seat, prompt, ref, options }, p) {
      const out = p.process({
        executable: "fake-agent",
        args: ref ? ["tell", ref] : ["spawn", seat.seat],
        stdin: prompt,
      });
      return {
        ref: ref ?? out.stdout.trim(),
        state: "working",
        holder: { runner: "fake", ...(options.model ? { model: options.model } : {}) },
      };
    },
    poll({ ref }, p) {
      p.process({ executable: "fake-agent", args: ["poll", ref] });
      return phase === "ended"
        ? { ref, state: "ended" }
        : phase === "work"
          ? { ref, state: "idle", work: WORK }
          : { ref, state: "working" };
    },
    end({ seat, ref }, p) {
      p.process({ executable: "fake-agent", args: ["end", ref] });
      endedRefs.push(`${ref}:${seat.seat}`);
    },
  });
  return { runner, endedRefs, setPhase: (p: "working" | "work" | "ended") => (phase = p) };
}

const brokenWith = (report: RunnerReport) =>
  defineRunner({
    id: "acme/runner/broken/1",
    options: fakeOptions,
    wake: ({ ref }, p) => (
      p.process({ executable: "fake-agent", args: ["wake"] }),
      ref ? { ref, state: "idle" } : report
    ),
    poll: ({ ref }) => ({ ref, state: "idle", work: WORK }),
    end: () => {},
  });

const withEnd = (end: (ref: string) => void) =>
  defineRunner({
    id: "acme/runner/end-contract/1",
    options: fakeOptions,
    wake: ({ ref }, p) => (
      p.process({ executable: "fake-agent", args: ["wake"] }),
      { ref: ref ?? "r-1", state: "working" }
    ),
    poll: ({ ref }) => ({ ref, state: "idle", work: WORK }),
    end: ({ ref }) => end(ref),
  });

const CLAUDE_INSTALL = `import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
import { claudeCodeRunner } from "telar/std";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const empty = contract("empty", {});
const work = protocol("work", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [step("advance", { from: "open", to: "mid", needs: [answer(w, empty)] }), step("finish", { from: "mid", to: "done", needs: [answer(w, empty)] })] });
export const acme = defineInstallation({ name: "acme", capabilities: ["process"], runners: [claudeCodeRunner], spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work], roster: { seating: {}, caps: {}, grants: { "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } } } }) });
export const { declare, call } = acme;
`;

describe("checkRunner (telar/contract)", () => {
  it("passes for a JS runner built with defineRunner", () => {
    const fake = makeJsFakeRunner();
    expect(
      checkRunner(fake.runner, {
        options: { model: "sonnet" },
        invalidOptions: [
          { options: { bogus: "x" }, path: ["bogus"] },
          { options: { model: "" }, path: ["model"] },
        ],
        powers: OK_POWERS,
        onPhase: (p) => fake.setPhase(p),
      }),
    ).toEqual([]);
    expect(fake.endedRefs).toEqual(["thread-1:s-000001", "thread-1:s-000001"]);
  });

  it("reports a runner whose second end on the same ref throws", () => {
    const ended = new Set<string>();
    const onceOnly = defineRunner({
      id: "acme/runner/once/1",
      options: fakeOptions,
      wake: () => ({ ref: "r-1", state: "working" }),
      poll: ({ ref }) => ({ ref, state: "idle" }),
      end: ({ ref }) => {
        if (ended.has(ref)) throw new Error(`${ref} already ended`);
        ended.add(ref);
      },
    });
    const violations = checkRunner(onceOnly, { options: {}, powers: OK_POWERS });
    expect(violations).toContainEqual({
      rule: "end",
      message: "a second end on the same ref threw: Error: r-1 already ended",
    });
  });

  it("accepts RUNNER_ALREADY_ENDED on vanished or repeated end and rejects other end errors", () => {
    const ended = new Set<string>();
    const throwsOnSecond = withEnd((ref) => {
      if (ended.has(ref)) throw new RunnerError(RUNNER_ALREADY_ENDED, `${ref} already ended`);
      ended.add(ref);
    });
    expect(checkRunner(throwsOnSecond, { options: {}, powers: OK_POWERS })).toEqual([]);

    const vanished = withEnd((ref) => {
      throw new RunnerError(RUNNER_ALREADY_ENDED, `${ref} not found`);
    });
    expect(checkRunner(vanished, { options: {}, powers: OK_POWERS })).toEqual([]);

    const runnerErr = withEnd((ref) => {
      throw new RunnerError("RUNNER_ERROR", `${ref} failed`);
    });
    expect(checkRunner(runnerErr, { options: {}, powers: OK_POWERS })).toEqual([
      { rule: "end", message: "end threw: RunnerError: r-1 failed" },
      { rule: "end", message: "a second end on the same ref threw: RunnerError: r-1 failed" },
    ]);

    const untypedCode = withEnd((ref) => {
      throw Object.assign(new Error(`${ref} not found`), { code: RUNNER_ALREADY_ENDED });
    });
    expect(checkRunner(untypedCode, { options: {}, powers: OK_POWERS })).toEqual([
      { rule: "end", message: "end threw: Error: r-1 not found" },
      { rule: "end", message: "a second end on the same ref threw: Error: r-1 not found" },
    ]);
  });

  it("refuses empty ref, missing grant, unknown report keys, invalid holder or identity, and invalid work", () => {
    const rulesOf = (r: ReturnType<typeof brokenWith>) =>
      checkRunner(r, { options: {}, powers: OK_POWERS }).map((v) => v.rule);
    const noRef = defineRunner({
      id: "acme/runner/broken/1",
      options: fakeOptions,
      wake: () => ({ ref: "", state: "working" }),
      poll: ({ ref }) => ({ ref, state: "idle" }),
      end: () => {},
    });
    expect(rulesOf(noRef)).toEqual(expect.arrayContaining(["wake", "grant"]));
    const legacy = { ref: "r-1", state: "idle" as const, labels: { runner: "old" } };
    expect(rulesOf(brokenWith(legacy))).toContain("report");
    expect(rulesOf(brokenWith({ ref: "r-1", state: "idle", holder: { runner: "" } }))).toContain(
      "holder",
    );
    expect(rulesOf(brokenWith({ ref: "r-1", state: "idle", holder: { "": "claude" } }))).toContain(
      "holder",
    );
    const identity = (env: string, value: string) =>
      rulesOf(brokenWith({ ref: "r-1", state: "idle", identity: { env, value } }));
    expect(identity("BB_THREAD_ID", "t-1")).not.toContain("identity");
    expect(identity("BB-THREAD", "t-1")).toContain("identity");
    expect(identity("BB_THREAD_ID", "")).toContain("identity");
    const typedSteal: RunnerReport = {
      ref: "r-1",
      state: "idle",
      // @ts-expect-error telar reserves holder.ref for the report's ref
      holder: { ref: "other" },
    };
    const stealsRef = checkRunner(brokenWith(typedSteal), {
      options: {},
      powers: OK_POWERS,
    }).map((v) => v.message);
    expect(stealsRef).toEqual(
      expect.arrayContaining([expect.stringContaining("holder.ref is reserved")]),
    );
    const badWorkItem = {
      id: "w-1",
      startedAt: "",
      endedAt: "2026-11-30T10:00:01Z",
      evidence: { readings: { usd: Number.NaN } },
      extra: true,
    };
    const workMsgs = checkRunner(brokenWith({ ref: "r-1", state: "idle", work: [badWorkItem] }), {
      options: {},
      powers: OK_POWERS,
    })
      .filter((v) => v.rule === "work")
      .map((v) => v.message);
    expect(workMsgs).toEqual(
      expect.arrayContaining([
        expect.stringContaining("unknown key"),
        expect.stringContaining("startedAt"),
        expect.stringContaining("finite"),
      ]),
    );
    expect(rulesOf(brokenWith({ ref: "r-1", state: "idle", lastReply: "done" }))).not.toContain(
      "lastReply",
    );
    const badReply: RunnerReport = {
      ref: "r-1",
      state: "idle",
      // @ts-expect-error lastReply must be a string
      lastReply: 42,
    };
    expect(rulesOf(brokenWith(badReply))).toContain("lastReply");
  });

  it("passes directly for TS telar.std/runner/claude-code/1", () => {
    const calls: (readonly string[])[] = [];
    const claudePowers: WorldPowers = {
      files: fakeFiles(),
      read: fakeRead(),
      roots: {},
      process: (req) => {
        calls.push([req.executable, ...(req.args ?? [])]);
        return {
          exitCode: 0,
          stdout:
            '{"session_id":"sess-42","uuid":"w-1","model":"sonnet","result":"stuck on missing token","total_cost_usd":0.12,"duration_ms":1500,"usage":{"input_tokens":50,"output_tokens":20}}',
          stderr: "",
          startedAt: "2026-11-30T10:00:00Z",
          endedAt: "2026-11-30T10:00:02Z",
        };
      },
      network: () => {
        throw new Error("unexpected network call");
      },
    };
    expect(
      checkRunner(claudeCodeRunner, {
        options: { model: "sonnet", effort: "high" },
        invalidOptions: [
          { options: { bogus: "x" }, path: ["bogus"] },
          { options: { model: "" }, path: ["model"] },
          { options: { effort: "" }, path: ["effort"] },
        ],
        powers: claudePowers,
      }),
    ).toEqual([]);
    expect(calls[0]?.[0]).toBe("claude");
    expect(calls[1]).toEqual(expect.arrayContaining(["--resume", "sess-42"]));
    const seat = {
      installation: "acme",
      seat: "s-000001",
      role: "worker",
      binding: { kind: "all" } as const,
    };
    const woke = claudeCodeRunner.wake(
      { seat, prompt: "go", debts: [], continuing: false, options: { model: "sonnet" } },
      claudePowers,
    );
    expect(woke.lastReply).toBe("stuck on missing token");
    expect(woke.work?.[0]?.evidence).toEqual({
      readings: { usd: 0.12, "tokens.input": 50, "tokens.output": 20 },
    });
  });

  it("enforces canonical ISO-UTC at, WorkEvidence type, and no readings.durationMs", () => {
    expect(evidenceProblems({ at: "2026-11-30T10:00:00.000Z" })).toEqual([]);
    expect(evidenceProblems({ at: "2026-11-30T10:00:00Z" })[0]).toContain(
      "2026-11-30T10:00:00.000Z",
    );
    expect(evidenceProblems({ at: "2026-11-30T10:00:00+00:00" })[0]).toContain(
      "YYYY-MM-DDTHH:MM:SS.sssZ",
    );
    expect(evidenceProblems({ readings: { durationMs: 10 } })[0]).toContain("durationMs");
    expect(workEvidenceProblems({ at: "2026-11-30T10:00:00.000Z" })[0]).toContain("startedAt");
    expect(workEvidenceProblems({ durationMs: 5 })[0]).toContain("startedAt");
    const base = {
      id: "w",
      startedAt: "2026-11-30T10:00:00.000Z",
      endedAt: "2026-11-30T10:00:01.000Z",
    };
    // @ts-expect-error WorkEvidence omits at
    const badAt: RunnerWork = { ...base, evidence: { at: "2026-11-30T10:00:01.000Z" } };
    // @ts-expect-error WorkEvidence omits durationMs
    const badDur: RunnerWork = { ...base, evidence: { durationMs: 1000 } };
    const withCases: RunnerWork = { ...base, cases: ["c-000001", "c-000002"] };
    expect([badAt.id, badDur.id, withCases.cases]).toEqual(["w", "w", ["c-000001", "c-000002"]]);
  });

  it("accepts readingsScope turn on work evidence only, and only beside readings", () => {
    const turn = { readings: { usd: 1 }, readingsScope: "turn" };
    expect(workEvidenceProblems(turn)).toEqual([]);
    expect(workEvidenceProblems({ ...turn, readingsScope: "session" })[0]).toContain('"turn"');
    expect(workEvidenceProblems({ readingsScope: "turn" })).toEqual([
      "readingsScope needs readings",
    ]);
    expect(workEvidenceProblems({ readings: {}, readingsScope: "turn" })).toEqual([
      "readingsScope needs readings",
    ]);
    expect(evidenceProblems(turn)).toEqual(['unknown evidence key "readingsScope"']);
  });

  it("matches the Rust claude-code runner argv and TELAR_SEAT parity baseline through host", () => {
    withScratchDir("telar-claude-parity-", (root) => {
      const bin = telarBinary();
      const [dir, binDir, logPath] = [join(root, "t"), join(root, "b"), join(root, "c.log")];
      for (const d of [dir, binDir]) mkdirSync(d, { recursive: true });
      writeFileSync(
        join(binDir, "claude"),
        `#!/bin/sh\n{ printf '%s' "\${TELAR_SEAT:-}"; for a in "$@"; do printf '\\t%s' "$(printf '%s' "$a" | tr '\\n' '|')"; done; printf '\\n'; } >> ${JSON.stringify(logPath)}\nprintf '{"session_id":"sess-42","uuid":"w-1","model":"sonnet","total_cost_usd":0.12,"usage":{"input_tokens":50}}\\n'\n`,
      );
      chmodSync(join(binDir, "claude"), 0o755);
      writeFileSync(join(dir, "installation.mjs"), CLAUDE_INSTALL);
      const env = {
        PATH: `${binDir}:/usr/bin:/bin`,
        XDG_CONFIG_HOME: join(root, "c"),
        XDG_DATA_HOME: join(root, "d"),
        XDG_STATE_HOME: join(root, "s"),
      };
      execFileSync(bin, ["init", "./installation.mjs"], { cwd: dir, env, stdio: "pipe" });
      writeFileSync(
        join(dir, "telar.config.ts"),
        `import { acme as i } from "./installation.mjs";\nexport default { ...i.config({ name: "acme", seating: { runner: ${JSON.stringify(CLAUDE_CODE_RUNNER_ID)}, options: { model: "sonnet", effort: "high" }, roles: { worker: { manual: false } } } }), initialCases: [{ kind: "open", protocol: "work", data: { title: "C" } }] };\n`,
      );
      execFileSync(bin, ["host", "--once"], { cwd: dir, env, stdio: "pipe" });
      const answerPath = join(root, "empty.json");
      writeFileSync(answerPath, "{}");
      execFileSync(bin, ["answer", "c-000001", answerPath], {
        cwd: dir,
        env: { ...env, TELAR_SEAT: "acme/s-000001" },
        stdio: "pipe",
      });
      execFileSync(bin, ["host", "--once"], { cwd: dir, env, stdio: "pipe" });

      const calls = readFileSync(logPath, "utf8")
        .trim()
        .split("\n")
        .map((line) => line.split("\t"));
      const [first = [], second = []] = calls;
      const opts = ["--model", "sonnet", "--effort", "high"];
      expect(calls).toHaveLength(2);
      expect([first[0], first[1], ...first.slice(3)]).toEqual([
        "acme/s-000001",
        "-p",
        "--output-format",
        "json",
        ...opts,
      ]);
      expect([second[0], second[1], ...second.slice(3)]).toEqual([
        "acme/s-000001",
        "-p",
        "--output-format",
        "json",
        "--resume",
        "sess-42",
        ...opts,
      ]);
    });
  });
});
