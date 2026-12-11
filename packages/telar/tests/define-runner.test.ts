import { describe, expect, it } from "vitest";
import {
  RunnerError,
  contract,
  defineClass,
  defineInstallation,
  defineRunner,
  fields,
  installation,
  mergeSeating,
  protocol,
  role,
  step,
  t,
  answer,
  type RunnerDebt,
  type StandardSchema,
} from "../src/spec.js";
import { CLAUDE_CODE_RUNNER_ID, claudeCodeRunner } from "../src/std.js";

const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [worker] });
const empty = contract("empty", {});
const work = protocol("work", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("finish", { from: "open", to: "done", needs: [answer(worker, empty)] })],
});

interface FakeOpts {
  readonly model?: string;
}

const fakeOptsSchema: StandardSchema<FakeOpts> = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate(raw) {
      if (raw === undefined) return { value: {} };
      if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
        return { issues: [{ message: "options must be an object" }] };
      }
      const entries: readonly [string, unknown][] = Object.entries(raw);
      let model: string | undefined;
      for (const [key, value] of entries) {
        if (key !== "model") {
          return { issues: [{ path: [key], message: `unknown option ${key}` }] };
        }
        if (value !== undefined && typeof value !== "string") {
          return { issues: [{ path: ["model"], message: "model must be a string" }] };
        }
        model = value;
      }
      return { value: model !== undefined ? { model } : {} };
    },
  },
};

describe("defineRunner", () => {
  it("validates id format and wires runner:wake, runner:poll, runner:end, and admission", () => {
    expect(CLAUDE_CODE_RUNNER_ID).toBe("telar.std/runner/claude-code/1");
    expect(() =>
      defineRunner({
        // @ts-expect-error bad-id does not match RunnerId template literal
        id: "bad-id",
        options: fakeOptsSchema,
        wake: () => ({ ref: "r1", state: "idle" }),
        poll: () => ({ ref: "r1", state: "idle" }),
        end: () => {},
      }),
    ).toThrow(RunnerError);

    const calls: string[] = [];
    const fake = defineRunner({
      id: "acme/runner/fake/1",
      options: fakeOptsSchema,
      wake({ seat, prompt, ref, options }) {
        calls.push(
          `wake:${seat.seat}:${JSON.stringify(seat.binding)}:${ref ?? "new"}:${options.model ?? ""}:${prompt}`,
        );
        return {
          ref: ref ?? "r-1",
          state: "working",
          holder: {
            runner: "fake",
            ...(options.model !== undefined ? { model: options.model } : {}),
          },
        };
      },
      poll({ ref }) {
        calls.push(`poll:${ref}`);
        return {
          ref,
          state: "idle",
          work: [
            {
              id: "w-1",
              startedAt: "2026-11-30T10:00:00Z",
              endedAt: "2026-11-30T10:00:05Z",
              evidence: { readings: { usd: 0.12, "tokens.input": 100 } },
            },
          ],
        };
      },
      end({ seat, ref }) {
        calls.push(`end:${ref}:${seat.seat}`);
      },
    });

    const acme = defineInstallation({
      name: "acme",
      capabilities: ["process"],
      runners: [fake, claudeCodeRunner],
      spec: ({ name }) =>
        installation({
          name,
          roles: [worker],
          classes: [ops],
          root: work,
          protocols: [work],
          roster: { seating: {}, caps: {}, grants: {} },
        }),
    });
    const fakeOnly = defineInstallation({
      name: "acme",
      capabilities: ["process"],
      runners: [fake],
      spec: () => acme.config({ name: "acme" }).spec,
    });

    expect(acme.declare.fills).toEqual(["runner:wake", "runner:poll", "runner:end"]);
    expect(acme.call({ type: "call", id: "1", point: "install:runners", args: {} })).toEqual({
      type: "answer",
      id: "1",
      value: ["acme/runner/fake/1", "telar.std/runner/claude-code/1"],
    });
    expect(
      acme.call({
        type: "call",
        id: "2",
        point: "install:runner-admit",
        args: { runner: "acme/runner/fake/1", options: { model: "sonnet" } },
      }),
    ).toEqual({ type: "answer", id: "2", value: { ok: true } });
    expect(
      acme.call({
        type: "call",
        id: "3",
        point: "install:runner-admit",
        args: { runner: "acme/runner/fake/1", options: { bad: 1 } },
      }),
    ).toEqual({
      type: "answer",
      id: "3",
      value: { ok: false, issues: [{ path: ["bad"], message: "unknown option bad" }] },
    });

    const woke = acme.call({
      type: "call",
      id: "4",
      point: "runner:wake",
      args: {
        runner: "acme/runner/fake/1",
        seat: {
          installation: "acme",
          seat: "s-000001",
          role: "worker",
          binding: { kind: "case", case_id: "c-000001" },
        },
        prompt: "go",
        debts: [],
        continuing: false,
        options: { model: "sonnet" },
      },
    });
    expect(woke).toEqual({
      type: "answer",
      id: "4",
      value: { ref: "r-1", state: "working", holder: { runner: "fake", model: "sonnet" } },
    });
    for (const binding of [
      { kind: "all" },
      { kind: "field", field: "scope", value: "api" },
      { kind: "ancestor", protocol: "sprint", case_id: "c-000001" },
    ]) {
      expect(
        acme.call({
          type: "call",
          id: "4b",
          point: "runner:wake",
          args: {
            runner: "acme/runner/fake/1",
            seat: { installation: "acme", seat: "s-000001", role: "worker", binding },
            prompt: "go",
            debts: [],
            continuing: false,
            options: {},
          },
        }),
      ).toMatchObject({ type: "answer", id: "4b" });
    }
    expect(
      acme.call({
        type: "call",
        id: "4c",
        point: "runner:wake",
        args: {
          runner: "acme/runner/fake/1",
          seat: { installation: "acme", seat: "s-000001", role: "worker" },
          prompt: "go",
          debts: [],
          continuing: false,
          options: {},
        },
      }),
    ).toMatchObject({ type: "error", id: "4c", code: "INVALID_INPUT" });
    expect(
      acme.call({
        type: "call",
        id: "4d",
        point: "runner:wake",
        args: {
          runner: "acme/runner/fake/1",
          seat: {
            installation: "acme",
            seat: "s-000001",
            role: "worker",
            binding: { kind: "all" },
          },
          prompt: "go",
          debts: [],
          options: {},
        },
      }),
    ).toMatchObject({
      type: "error",
      id: "4d",
      code: "INVALID_INPUT",
      message: "runner:wake requires a boolean continuing",
    });
    expect(
      acme.call({
        type: "call",
        id: "5",
        point: "runner:poll",
        args: { runner: "acme/runner/fake/1", ref: "r-1", options: {} },
      }),
    ).toMatchObject({ type: "answer", id: "5", value: { ref: "r-1", state: "idle" } });
    expect(
      acme.call({
        type: "call",
        id: "6",
        point: "runner:end",
        args: {
          runner: "acme/runner/fake/1",
          seat: {
            installation: "acme",
            seat: "s-000001",
            role: "worker",
            binding: { kind: "case", case_id: "c-000001" },
          },
          ref: "r-1",
          options: {},
        },
      }),
    ).toEqual({ type: "answer", id: "6", value: {} });
    expect(calls).toEqual([
      'wake:s-000001:{"kind":"case","case_id":"c-000001"}:new:sonnet:go',
      'wake:s-000001:{"kind":"all"}:new::go',
      'wake:s-000001:{"kind":"field","field":"scope","value":"api"}:new::go',
      'wake:s-000001:{"kind":"ancestor","protocol":"sprint","case_id":"c-000001"}:new::go',
      "poll:r-1",
      "end:r-1:s-000001",
    ]);

    const configured = acme.config({
      name: "acme",
      seating: {
        runner: "acme/runner/fake/1",
        options: { model: "sonnet" },
        roles: {
          worker: { runner: "telar.std/runner/claude-code/1", options: { effort: "high" } },
        },
      },
    });
    expect(configured.seating?.runner).toBe("acme/runner/fake/1");
    expect(
      mergeSeating<readonly [typeof fake, typeof claudeCodeRunner]>(
        {
          runner: "acme/runner/fake/1",
          options: { model: "sonnet" },
          onStuckRole: "worker",
          roles: {
            worker: {
              manual: false,
              runner: "telar.std/runner/claude-code/1",
              options: { effort: "low" },
            },
          },
        },
        {
          runner: "acme/runner/fake/1",
          options: { model: "opus" },
          roles: {
            worker: { runner: "telar.std/runner/claude-code/1", options: { model: "haiku" } },
          },
        },
      ),
    ).toEqual({
      runner: "acme/runner/fake/1",
      options: { model: "opus" },
      onStuckRole: "worker",
      roles: {
        worker: {
          manual: false,
          runner: "telar.std/runner/claude-code/1",
          options: { effort: "low", model: "haiku" },
        },
      },
    });
    expect(
      mergeSeating<readonly [typeof fake, typeof claudeCodeRunner]>(
        { onStuckRole: "worker", wakeTimeoutMs: 45_000, pollTimeoutMs: 20_000 },
        { onStuckRole: "chief", wakeTimeoutMs: 90_000 },
      ),
    ).toEqual({
      onStuckRole: "chief",
      wakeTimeoutMs: 90_000,
      pollTimeoutMs: 20_000,
      roles: {},
    });
    expect(
      mergeSeating<readonly [typeof fake, typeof claudeCodeRunner]>(
        { wakeTimeoutMs: 2_000, pollTimeoutMs: 3_000 },
        { wakeTimeoutMs: undefined, pollTimeoutMs: undefined },
      ),
    ).toEqual({
      wakeTimeoutMs: 2_000,
      pollTimeoutMs: 3_000,
      roles: {},
    });
    const mergedNull: unknown = Reflect.apply(mergeSeating, undefined, [
      { wakeTimeoutMs: 2_000, pollTimeoutMs: 3_000 },
      { wakeTimeoutMs: null, pollTimeoutMs: null },
    ]);
    expect(mergedNull).toEqual({
      wakeTimeoutMs: null,
      pollTimeoutMs: null,
      roles: {},
    });

    const negativeCases = (): void => {
      acme.config({
        name: "acme",
        // @ts-expect-error unknown runner id rejected at compile time
        seating: { roles: { worker: { runner: "acme/runner/nope/1" } } },
      });
      acme.config({
        name: "acme",
        // @ts-expect-error wrong option key for acme/runner/fake/1 rejected at compile time
        seating: { roles: { worker: { runner: "acme/runner/fake/1", options: { bogus: "x" } } } },
      });
      acme.config({
        name: "acme",
        // @ts-expect-error wrong option key for std claude-code runner rejected at compile time
        seating: { runner: "telar.std/runner/claude-code/1", options: { bogus: "x" } },
      });
      fakeOnly.config({
        name: "acme",
        // @ts-expect-error undeclared std runner rejected when not listed in runners
        seating: { runner: "telar.std/runner/claude-code/1" },
      });
    };
    expect(typeof negativeCases).toBe("function");
  });

  it("passes runner:wake continuing through dispatch to the runner's wake", () => {
    const seen: { readonly ref: string | undefined; readonly continuing: boolean }[] = [];
    const fake = defineRunner({
      id: "acme/runner/fake/1",
      options: fakeOptsSchema,
      wake({ ref, continuing }) {
        seen.push({ ref, continuing });
        return { ref: ref ?? "r-1", state: "idle" };
      },
      poll: ({ ref }) => ({ ref, state: "idle" }),
      end: () => {},
    });
    const acme = defineInstallation({
      name: "acme",
      capabilities: ["process"],
      runners: [fake],
      spec: ({ name }) =>
        installation({
          name,
          roles: [worker],
          classes: [ops],
          root: work,
          protocols: [work],
          roster: { seating: {}, caps: {}, grants: {} },
        }),
    });
    const wake = (id: string, extra: Record<string, unknown>) =>
      acme.call({
        type: "call",
        id,
        point: "runner:wake",
        args: {
          runner: "acme/runner/fake/1",
          seat: {
            installation: "acme",
            seat: "s-000001",
            role: "worker",
            binding: { kind: "all" },
          },
          prompt: "go",
          debts: [],
          options: {},
          ...extra,
        },
      });

    expect(wake("a", { ref: "r-9", continuing: true })).toMatchObject({
      type: "answer",
      id: "a",
      value: { ref: "r-9" },
    });
    expect(wake("b", { ref: "r-9", continuing: false })).toMatchObject({ type: "answer", id: "b" });
    expect(seen).toEqual([
      { ref: "r-9", continuing: true },
      { ref: "r-9", continuing: false },
    ]);
  });

  it("passes runner:wake debts through dispatch and refuses a missing or malformed debts array", () => {
    const seen: (readonly RunnerDebt[])[] = [];
    const fake = defineRunner({
      id: "acme/runner/fake/1",
      options: fakeOptsSchema,
      wake({ debts }) {
        seen.push(debts);
        return { ref: "r-1", state: "idle" };
      },
      poll: ({ ref }) => ({ ref, state: "idle" }),
      end: () => {},
    });
    const acme = defineInstallation({
      name: "acme",
      capabilities: ["process"],
      runners: [fake],
      spec: ({ name }) =>
        installation({
          name,
          roles: [worker],
          classes: [ops],
          root: work,
          protocols: [work],
          roster: { seating: {}, caps: {}, grants: {} },
        }),
    });
    const wake = (id: string, debts: unknown) =>
      acme.call({
        type: "call",
        id,
        point: "runner:wake",
        args: {
          runner: "acme/runner/fake/1",
          seat: {
            installation: "acme",
            seat: "s-000001",
            role: "worker",
            binding: { kind: "all" },
          },
          prompt: "go",
          continuing: false,
          options: {},
          ...(debts === undefined ? {} : { debts }),
        },
      });
    const debts = [
      { case: "c-000001", role: "worker", shape: "done" },
      { case: "c-000002", role: "worker", shape: "ack", message: "f-000007" },
    ];
    expect(wake("a", debts)).toMatchObject({ type: "answer", id: "a" });
    expect(wake("b", [])).toMatchObject({ type: "answer", id: "b" });
    expect(seen).toEqual([debts, []]);
    for (const bad of [
      undefined,
      {},
      [{ case: "c-000001", role: "worker" }],
      [{ ...debts[0], message: 7 }],
    ]) {
      expect(wake("c", bad)).toMatchObject({
        type: "error",
        code: "INVALID_INPUT",
        message: "runner:wake requires a debts array",
      });
    }
  });

  it("allows empty or omitted ref on runner:end while runner:poll still requires non-empty ref", () => {
    const ended: string[] = [];
    const fake = defineRunner({
      id: "acme/runner/fake/1",
      options: fakeOptsSchema,
      wake: () => ({ ref: "r-1", state: "idle" }),
      poll: ({ ref }) => ({ ref, state: "idle" }),
      end({ seat, ref }) {
        ended.push(`${seat.seat}:${ref}`);
      },
    });
    const acme = defineInstallation({
      name: "acme",
      capabilities: ["process"],
      runners: [fake],
      spec: ({ name }) =>
        installation({
          name,
          roles: [worker],
          classes: [ops],
          root: work,
          protocols: [work],
          roster: { seating: {}, caps: {}, grants: {} },
        }),
    });
    const seat = {
      installation: "acme",
      seat: "s-000001",
      role: "worker",
      binding: { kind: "case", case_id: "c-000001" },
    };
    expect(
      acme.call({
        type: "call",
        id: "e1",
        point: "runner:end",
        args: { runner: "acme/runner/fake/1", seat, ref: "", options: {} },
      }),
    ).toEqual({ type: "answer", id: "e1", value: {} });
    expect(
      acme.call({
        type: "call",
        id: "e2",
        point: "runner:end",
        args: { runner: "acme/runner/fake/1", seat, options: {} },
      }),
    ).toEqual({ type: "answer", id: "e2", value: {} });
    expect(
      acme.call({
        type: "call",
        id: "e3",
        point: "runner:end",
        args: { runner: "acme/runner/fake/1", seat, ref: 42, options: {} },
      }),
    ).toMatchObject({
      type: "error",
      id: "e3",
      code: "INVALID_INPUT",
      message: "runner:end ref must be a string when given",
    });
    expect(
      acme.call({
        type: "call",
        id: "p1",
        point: "runner:poll",
        args: { runner: "acme/runner/fake/1", ref: "", options: {} },
      }),
    ).toMatchObject({
      type: "error",
      id: "p1",
      code: "INVALID_INPUT",
      message: "runner:poll requires a non-empty string ref",
    });
    expect(ended).toEqual(["s-000001:", "s-000001:"]);
  });
});
