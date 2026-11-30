import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { checkRunner, type RunnerSubject } from "../src/contract.js";
import {
  CLAUDE_CODE_RUNNER_ID,
  PowerError,
  RunnerError,
  defineRunner,
  type ClaudeCodeRunnerOptions,
  type RunnerReport,
  type RunnerState,
  type StandardSchema,
  type WorldPowers,
} from "../src/spec.js";
import { telarBinary, withScratchDir } from "./telar-bin.js";

const fakeOptions: StandardSchema<{ readonly model?: string }> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate(raw) {
      if (raw === undefined) return { value: {} };
      if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
        return { issues: [{ message: "must be object" }] };
      }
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
    readings: { usd: 0.05 },
  },
] as const;

const OK_POWERS: WorldPowers = {
  process: (req) => ({
    exitCode: 0,
    stdout: req.args?.[0] === "spawn" ? "thread-1" : "{}",
    stderr: "",
  }),
};

function jsonStr(raw: string, key: string): string | undefined {
  const obj: unknown = JSON.parse(raw);
  const val: unknown = typeof obj === "object" && obj !== null ? Reflect.get(obj, key) : undefined;
  return typeof val === "string" ? val : undefined;
}

function isClaudeGranted(powers: WorldPowers): boolean {
  try {
    powers.process({ executable: "claude", args: [] });
    return true;
  } catch (err) {
    return !(
      (err instanceof PowerError || err instanceof RunnerError) &&
      err.code === "GRANT_REFUSED"
    );
  }
}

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
    end({ ref }, p) {
      p.process({ executable: "fake-agent", args: ["end", ref] });
      endedRefs.push(ref);
    },
  });
  return { runner, endedRefs, setPhase: (p: "working" | "work" | "ended") => (phase = p) };
}

const CLAUDE_INSTALL = `import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const work = protocol("work", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(w, contract("empty", {}))] })] });
export const acme = defineInstallation({ name: "acme", spec: ({ name, grants }) => installation({ name, governedBy: ops, roles: [w], classes: [ops], root: work, protocols: [work], roster: { seating: {}, caps: {}, grants } }) });
export const { declare, call } = acme;
`;

function claudeHostSubject(root: string): {
  readonly subject: RunnerSubject<ClaudeCodeRunnerOptions>;
  readonly logPath: string;
} {
  const bin = telarBinary();
  const [dir, binDir, logPath] = [join(root, "t"), join(root, "b"), join(root, "c.log")];
  for (const d of [dir, binDir]) mkdirSync(d, { recursive: true });
  writeFileSync(
    join(binDir, "claude"),
    `#!/bin/sh\nprintf 'CALL env=%s args=%s\\n' "\${TELAR_SEAT:-}" "$(printf '%s' "$*" | tr '\\n' '|')" >> ${JSON.stringify(logPath)}\nprintf '{"session_id":"sess-42","uuid":"w-1","model":"sonnet","total_cost_usd":0.12,"usage":{"input_tokens":50}}\\n'\n`,
  );
  chmodSync(join(binDir, "claude"), 0o755);
  writeFileSync(join(dir, "installation.mjs"), CLAUDE_INSTALL);
  const xdg = (p: string) => ({
    PATH: `${binDir}:/usr/bin:/bin`,
    XDG_CONFIG_HOME: join(root, `${p}c`),
    XDG_DATA_HOME: join(root, `${p}d`),
    XDG_STATE_HOME: join(root, `${p}s`),
  });
  const env = xdg("m-");
  const telar = (args: string[], e = env) =>
    spawnSync(bin, args, { cwd: dir, env: e, encoding: "utf8" });
  execFileSync(bin, ["init", "./installation.mjs"], { cwd: dir, env, stdio: "pipe" });
  const writeCfg = (options: unknown, granted: boolean) =>
    writeFileSync(
      join(dir, "telar.config.ts"),
      `import { acme as i } from "./installation.mjs";\nexport default i.config({ name: "acme", grants: ${JSON.stringify(granted ? { "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } } : {})}, initialCases: [{ kind: "open", protocol: "work", data: { title: "C" } }], seating: { runner: ${JSON.stringify(CLAUDE_CODE_RUNNER_ID)}, options: ${JSON.stringify(options)}, roles: { worker: { binding: "case" } } } } as never);\n`,
    );
  const seatReport = (fallback: string): RunnerReport => {
    const raw = readFileSync(join(env.XDG_STATE_HOME, "telar/acme/seats/s-000001.json"), "utf8");
    const st = jsonStr(raw, "lastState");
    const state: RunnerState = st === "working" || st === "ended" ? st : "idle";
    return { ref: jsonStr(raw, "runnerRef") ?? fallback, state, work: WORK };
  };
  const subject: RunnerSubject<ClaudeCodeRunnerOptions> = {
    id: CLAUDE_CODE_RUNNER_ID,
    admitOptions(raw) {
      writeCfg(raw, true);
      const res = telar(["check"]);
      if (res.status === 0) return { ok: true, value: raw };
      const msg = jsonStr(res.stderr, "message") ?? "refused";
      const key = /seating\.options\.([a-zA-Z0-9_-]+)/.exec(msg)?.[1];
      return { ok: false, issues: [{ path: key ? [key] : [], message: msg }] };
    },
    wake({ options }, powers) {
      const granted = isClaudeGranted(powers);
      writeCfg(options, granted);
      const res = telar(["host", "--once"], granted ? env : xdg("d-"));
      if (res.status !== 0)
        throw new RunnerError(
          jsonStr(res.stderr, "code") ?? "RUNNER_ERROR",
          jsonStr(res.stderr, "message") ?? res.stderr,
        );
      return seatReport("");
    },
    poll: ({ ref }) => seatReport(ref),
    end() {
      const ans = join(root, "e.json");
      writeFileSync(ans, "{}\n");
      execFileSync(bin, ["answer", "c-000001", ans], {
        cwd: dir,
        env: { ...env, TELAR_SEAT: "acme/s-000001" },
        stdio: "pipe",
      });
      execFileSync(bin, ["host", "--once"], { cwd: dir, env, stdio: "pipe" });
      if (seatReport("").ref !== "") throw new Error("expected runnerRef cleared");
    },
  };
  return { subject, logPath };
}

describe("checkRunner (telar/contract)", () => {
  it("passes for a JS runner built with defineRunner and catches violations", () => {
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
    expect(fake.endedRefs).toEqual(["thread-1"]);
    const broken = defineRunner({
      id: "acme/runner/broken/1",
      options: fakeOptions,
      wake: () => ({ ref: "", state: "working" }),
      poll: ({ ref }) => ({ ref, state: "idle" }),
      end: () => {},
    });
    const rules = checkRunner(broken, { options: {}, powers: OK_POWERS }).map((v) => v.rule);
    expect(rules).toContain("wake");
    expect(rules).toContain("grant");
  });

  it("passes for Rust telar.std/runner/claude-code/1 with a fake claude on PATH", () => {
    withScratchDir("telar-claude-contract-", (dir) => {
      const { subject, logPath } = claudeHostSubject(dir);
      expect(
        checkRunner(subject, {
          options: { model: "sonnet", effort: "high" },
          invalidOptions: [{ options: { bogus: "x" }, path: ["bogus"] }],
          powers: OK_POWERS,
        }),
      ).toEqual([]);
      const lines = readFileSync(logPath, "utf8").trim().split("\n");
      expect(lines).toHaveLength(2);
      expect(lines[0]).toContain("env=acme/s-000001");
      expect(lines[1]).toContain("--resume sess-42");
    });
  });
});
