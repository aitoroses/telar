import { describe, expect, it } from "vitest";
import { checkObserver } from "../src/contract.js";
import {
  defineInstallation,
  defineObserver,
  fakeFiles,
  fakeRead,
  type StandardSchema,
  type WorldPowers,
} from "../src/spec.js";

interface FlagParams {
  readonly executable: string;
}

const flagParams: StandardSchema<FlagParams> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) => {
      const executable: unknown =
        typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
      return typeof executable === "string" && executable.length > 0
        ? { value: { executable } }
        : { issues: [{ path: ["executable"], message: "executable must be a non-empty string" }] };
    },
  },
};

function world(stdout: string): WorldPowers {
  return {
    files: fakeFiles(),
    read: fakeRead(),
    network: () => {
      throw new Error("unexpected network call");
    },
    roots: {},
    process: () => ({
      exitCode: 0,
      stdout,
      stderr: "",
      startedAt: "2026-01-01T00:00:00Z",
      endedAt: "2026-01-01T00:00:01Z",
    }),
  };
}

const flag = defineObserver({
  id: "acme/observe/flag/1",
  params: flagParams,
  observe: ({ check, args, params }, powers) => {
    const out = powers.process({
      executable: params.executable,
      args: [check],
      stdin: JSON.stringify(args),
    });
    const state = out.stdout.trim();
    if (state === "pending") return { ok: null };
    return { ok: state === "on", evidence: { refs: [{ kind: "flag", id: check }] } };
  },
});

const cases = [
  { check: "launch", args: { env: "prod" }, powers: world("on"), ok: true },
  { check: "launch", args: { env: "prod" }, powers: world("off"), ok: false },
  { check: "launch", args: { env: "prod" }, powers: world("pending"), ok: null },
];

describe("the observer contract", () => {
  it("holds for a JS fake", () => {
    expect(
      checkObserver(flag, {
        params: { executable: "flags" },
        invalidParams: [{ params: { executable: "" }, path: ["executable"] }],
        cases,
      }),
    ).toEqual([]);
  });

  it("catches evidence on a pending answer, a status out of range, and an impure observer", () => {
    let calls = 0;
    const broken = defineObserver({
      id: "acme/observe/broken/1",
      params: flagParams,
      observe: () => {
        calls += 1;
        return calls % 2 === 0
          ? { ok: null, evidence: { refs: [{ kind: "x" }] } }
          : { ok: true, evidence: { status: 42 } };
      },
    });
    const rules = checkObserver(broken, {
      params: { executable: "flags" },
      cases: [{ check: "launch", args: {}, ok: true }],
    }).map((v) => v.rule);
    expect(rules).toEqual(expect.arrayContaining(["evidence", "pure"]));
  });

  it("refuses non-canonical evidence.at with the canonical format in the message", () => {
    const badAt = defineObserver({
      id: "acme/observe/bad-at/1",
      params: flagParams,
      observe: () => ({ ok: true, evidence: { at: "2026-11-30T10:00:00Z" } }),
    });
    const [v] = checkObserver(badAt, {
      params: { executable: "flags" },
      cases: [{ check: "launch", args: {}, ok: true }],
    });
    expect(v?.rule).toBe("evidence");
    expect(v?.message).toContain("YYYY-MM-DDTHH:MM:SS.sssZ");
  });

  it("admits a waiting reason beside ok: null", () => {
    const waitObs = defineObserver({
      id: "acme/observe/wait-flag/1",
      params: flagParams,
      observe: ({ check }, powers) => {
        const out = powers.process({ executable: "flags", args: [check], stdin: "{}" });
        return out.stdout.trim() === "on"
          ? { ok: true }
          : { ok: null, waiting: "release not published yet" };
      },
    });
    expect(
      checkObserver(waitObs, {
        params: { executable: "flags" },
        cases: [
          { check: "release.published", args: {}, powers: world("pending"), ok: null },
          { check: "release.published", args: {}, powers: world("on"), ok: true },
        ],
      }),
    ).toEqual([]);
  });
});

describe("an installation's observers", () => {
  const install = defineInstallation({
    name: "acme",
    spec: () => {
      throw new Error("unused");
    },
    observers: [flag],
  });

  it("are declared and observed through observer:observe", () => {
    expect(install.declare.fills).toContain("observer:observe");
    expect(install.call({ type: "call", id: "1", point: "install:observers" })).toEqual({
      type: "answer",
      id: "1",
      value: ["acme/observe/flag/1"],
    });
    const admit = install.call({
      type: "call",
      id: "2",
      point: "install:observer-admit",
      args: { observer: "acme/observe/flag/1", params: {} },
    });
    expect(admit).toMatchObject({ value: { ok: false, issues: [{ path: ["executable"] }] } });
    const unknown = install.call({
      type: "call",
      id: "3",
      point: "observer:observe",
      args: { observer: "acme/observe/nope/1", check: "c", args: {}, params: {} },
    });
    expect(unknown).toMatchObject({ type: "error", code: "UNKNOWN_OBSERVER" });
  });
});
