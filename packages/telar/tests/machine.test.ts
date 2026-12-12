import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { telarBinary, withScratchDir } from "./telar-bin.js";
import { describe, expect, it } from "vitest";
import { machine, type MachineConfig, type QuotaReader } from "../src/std.js";

const cfg: MachineConfig = {
  name: "machine",
  delegate: ["pause"],
  capacity: { turns: 2 },
  accounts: {
    "account-a": { provider: "sample", cap: 0.8 },
    "account-b": { provider: "sample", cap: 1 },
  },
  installations: { alpha: { accounts: ["account-a"] }, beta: { accounts: ["account-b"] } },
  policy: {
    spend: [["account-a"], ["account-b"]],
    quota: { refreshMs: 500, staleAfterMs: 2000 },
    leases: { heartbeatMs: 5000, expiresAfterMs: 15000 },
  },
};
const now = "2026-01-01T00:00:00.000Z";
const poll = (reader: QuotaReader, last?: string) => {
  const inst = machine.withReaders({ sample: reader });
  const source = inst.config(cfg).sources["account-a"];
  return inst.call({
    type: "call",
    id: "1",
    point: "source:poll",
    args: { ...source, now, ...(last ? { last: { key: last, at: last } } : {}) },
  });
};
describe("shared quota observations", () => {
  it("binds observations to accounts and preserves concurrent windows", () => {
    const snapshot = {
      kind: "observed",
      observedAt: Date.parse(now),
      windows: [
        { id: "short", usedFraction: 0.1, resetsAt: Date.parse(now) + 5000 },
        { id: "long", usedFraction: 0.65 },
      ],
    } as const;
    const observed = poll((id) => (id === "account-a" ? snapshot : { kind: "unavailable" }));
    expect(observed).toMatchObject({
      type: "answer",
      value: { events: [{ data: { reading: JSON.stringify(snapshot) } }] },
    });
    expect(poll(() => snapshot, now)).toMatchObject({ type: "answer", value: { events: [] } });
  });
  it("redacts observer errors and rejects malformed readings", () => {
    for (const read of [
      () => {
        throw new Error("sensitive provider response");
      },
      () => ({
        kind: "observed" as const,
        observedAt: 0,
        windows: [{ id: "invalid", usedFraction: 2 }],
      }),
    ]) {
      expect(poll(read)).toMatchObject({
        type: "answer",
        value: { events: [{ data: { reading: JSON.stringify({ kind: "unavailable" }) } }] },
      });
    }
  });
  it("refuses an unknown account in a grant", () => {
    const result = machine.call({
      type: "call",
      id: "1",
      point: "install:admit",
      args: { config: { ...cfg, installations: { alpha: { accounts: ["unknown"] } } } },
    });
    expect(JSON.stringify(result)).toContain("installations.alpha.accounts");
  });
});

describe("account selection", () => {
  const reading = {
    kind: "observed",
    observedAt: 100,
    windows: [
      { id: "short", usedFraction: 0.2, resetsAt: 5000 },
      { id: "long", usedFraction: 0.3, resetsAt: 8000 },
    ],
  } as const;
  const groups = [["account-a", "account-b"]];
  const state = { "account-a": { reading }, "account-b": { reading } };
  const request = { installation: "alpha", nowMs: 150, groups, state };
  const shared = { ...cfg, installations: { alpha: { accounts: groups.flat() } } };
  it("filters by installation before exposing candidates", () => {
    expect(machine.explain(cfg, request)).toEqual({
      preferred: "account-a",
      accounts: [{ account: "account-a", reason: "eligible", nextAt: 5000 }],
    });
    expect(machine.explain(cfg, { ...request, installation: "beta" }).preferred).toBe("account-b");
    expect(machine.explain(cfg, { ...request, installation: "missing" })).toEqual({ accounts: [] });
  });
  it("respects every window and outstanding commitments", () => {
    const result = machine.explain(shared, {
      ...request,
      state: { ...state, "account-a": { reading, committedFraction: 0.5 } },
    });
    expect(result.preferred).toBe("account-b");
    expect(result.accounts[0]).toEqual({ account: "account-a", reason: "exhausted", nextAt: 8000 });
  });
  it("never treats stale or expired readings as new allowance", () => {
    expect(machine.explain(cfg, { ...request, nowMs: 2100 }).accounts[0]?.reason).toBe("stale");
    const expired = { ...reading, windows: [{ id: "short", usedFraction: 0.2, resetsAt: 150 }] };
    expect(
      machine.explain(cfg, { ...request, state: { "account-a": { reading: expired } } }).accounts[0]
        ?.reason,
    ).toBe("refresh");
    expect(machine.explain(cfg, { ...request, state: {} }).accounts[0]?.reason).toBe("missing");
  });
  it("honors role preference then spending tiers then reset order", () => {
    const candidate = {
      ...request,
      state: {
        ...state,
        "account-b": {
          reading: { ...reading, windows: [{ id: "soon", resetsAt: 200, usedFraction: 0.1 }] },
        },
      },
    };
    expect(machine.explain(shared, candidate).preferred).toBe("account-a");
    expect(
      machine.explain({ ...shared, policy: { ...shared.policy, spend: groups } }, candidate)
        .preferred,
    ).toBe("account-b");
    expect(
      machine.explain(shared, { ...candidate, groups: [["account-b"], ["account-a"]] }).preferred,
    ).toBe("account-b");
  });
  it("reports the earliest retry when all accounts are cooling", () => {
    expect(
      machine.explain(shared, {
        ...request,
        state: { "account-a": { limitedUntil: 400 }, "account-b": { limitedUntil: 200 } },
      }).retryAt,
    ).toBe(200);
  });
});

it("polls again as soon as the earliest window resets", () => {
  const inst = machine.withReaders({
    sample: (_account, at) => ({
      kind: "observed",
      observedAt: at,
      windows: [{ id: "near", usedFraction: 0.6, resetsAt: at + 50 }],
    }),
  });
  const source = inst.config(cfg).sources["account-a"];
  const run = (time: string, last?: unknown) =>
    inst.call({
      type: "call",
      id: "1",
      point: "source:poll",
      args: { ...source, now: time, last },
    });
  const event = run(now);
  const key = now + "/" + (Date.parse(now) + 50);
  const at = now;
  expect(event).toMatchObject({ value: { events: [{ key, at }] } });
  expect(run("2026-01-01T00:00:00.049Z", { key, at })).toMatchObject({ value: { events: [] } });
  expect(run("2026-01-01T00:00:00.050Z", { key, at })).toMatchObject({
    value: { events: [{ at: "2026-01-01T00:00:00.050Z" }] },
  });
});

it("records and replays quota without retaining extra provider fields", () => {
  withScratchDir("telar-quota-", (dir) => {
    const run = (...args: string[]) =>
      execFileSync(telarBinary(), args, {
        cwd: dir,
        env: {
          ...process.env,
          HOME: dir,
          XDG_STATE_HOME: join(dir, "state"),
          XDG_DATA_HOME: join(dir, "data"),
          XDG_CONFIG_HOME: join(dir, "config"),
          XDG_CACHE_HOME: join(dir, "cache"),
        },
        encoding: "utf8",
        stdio: "pipe",
      });
    writeFileSync(
      join(dir, "installation.ts"),
      `
      import {machine as std} from "telar/std"
      export const machine = std.withReaders({sample:(_id,now)=>({kind:"observed",observedAt:now,windows:[{id:"short",usedFraction:0.31,extra:"sensitive-sample"}]})})
      export const {declare,call}=machine
    `,
    );
    run("init", "./installation.ts");
    writeFileSync(
      join(dir, "telar.config.ts"),
      `import {machine} from "./installation.ts"
      export default machine.config(${JSON.stringify(cfg)})`,
    );
    run("update");
    run("check");
    run("host", "--once");
    const rows = run("query", "accounts", "--json");
    expect(rows).toContain("account-a");
    expect(rows).toContain("account-b");
    expect(rows).toContain("0.31");
    expect(rows).not.toContain("sensitive-sample");
    const answer = (seat: string, data: object) => {
      writeFileSync(
        join(dir, "answer.json"),
        JSON.stringify({ reason: "Drain", expires: { kind: "duration", ms: 5000 }, ...data }),
      );
      return run("answer", "c-000001", "answer.json", "--seat", seat);
    };
    expect(() => answer("s-000001", { kind: "pause", account: "not-declared" })).toThrow();
    expect(() =>
      answer("s-000001", {
        kind: "pause",
        account: "account-a",
        expires: { kind: "reset", window: "fake", account: "account-a", at: 300 },
      }),
    ).toThrow();
    expect(() => answer("s-000001", { kind: "limit", turns: 1 })).toThrow();
    expect(answer("s-000001", { kind: "pause", account: "account-a" })).toContain(
      "ANSWER_RECORDED",
    );
    expect(answer("s-000002", { kind: "limit", turns: 1 })).toContain("ANSWER_RECORDED");
    expect(run("query", "overrides", "--json")).toContain('"count":2');
    expect(run("query", "leases", "--json")).toContain('"count":0');
    run("replay");
  });
});

const sample = {
  account: "account-a",
  at: 100,
  reading: JSON.stringify({
    kind: "observed",
    observedAt: 100,
    windows: [{ id: "near", usedFraction: 0.72, resetsAt: 500 }],
  }),
};
function allocate(changes: Record<string, unknown> = {}) {
  return machine.call({
    type: "call",
    id: "1",
    point: "hook:machine.allocate",
    args: {
      config: cfg,
      installation: "alpha",
      nowMs: 150,
      groups: [["account-a", "account-b"]],
      active: [],
      returned: [],
      observations: [sample],
      ...changes,
    },
  });
}
const change = (window: string) => ({
  kind: "pause",
  at: 110,
  observation: sample,
  data: { account: "account-a", expires: { kind: "reset", account: "account-a", window } },
});

describe("shared allocation", () => {
  it("tracks outstanding reservations until a later reading covers a return", () => {
    expect(allocate()).toMatchObject({ value: { preferred: "account-a" } });
    expect(allocate({ active: [{ account: "account-a", expiresAt: 200 }] })).toMatchObject({
      value: { reason: "unavailable" },
    });
    expect(allocate({ returned: [{ account: "account-a", at: 100 }] })).toMatchObject({
      value: { reason: "unavailable" },
    });
    expect(allocate({ returned: [{ account: "account-a", at: 99 }] })).toMatchObject({
      value: { preferred: "account-a" },
    });
    expect(
      allocate({ returned: [{ account: "account-a", at: 99, limitedUntil: 220 }] }),
    ).toMatchObject({ value: { reason: "unavailable", retryAt: 220 } });
  });
  it("holds the last turn after heartbeat loss", () => {
    expect(
      allocate({
        active: [
          { account: "account-a", expiresAt: 100 },
          { account: "account-b", expiresAt: 300 },
        ],
      }),
    ).toMatchObject({ value: { reason: "quarantined" } });
  });
  it("binds reset expiry to the named window observed before the answer", () => {
    expect(allocate({ overrides: [change("near")] })).toMatchObject({ value: { retryAt: 500 } });
    expect(allocate({ overrides: [change("unknown")] })).toMatchObject({
      value: { preferred: "account-a" },
    });
    expect(
      allocate({
        overrides: [change("near")],
        nowMs: 501,
        observations: [
          {
            account: "account-a",
            at: 501,
            reading: JSON.stringify({
              kind: "observed",
              observedAt: 501,
              windows: [{ id: "near", usedFraction: 0, resetsAt: 900 }],
            }),
          },
        ],
      }),
    ).toMatchObject({ value: { preferred: "account-a" } });
  });
  it("expires delegated decisions and drains existing grants", () => {
    const pause = {
      kind: "pause",
      at: 100,
      data: { account: "account-a", expires: { kind: "duration", ms: 100 } },
    };
    expect(allocate({ overrides: [pause] })).toMatchObject({
      value: { reason: "unavailable", retryAt: 200 },
    });
    expect(allocate({ overrides: [pause], nowMs: 200 })).toMatchObject({
      value: { preferred: "account-a" },
    });
    const limit = {
      kind: "limit",
      at: 100,
      data: { turns: 1, expires: { kind: "deadline", at: 300 } },
    };
    expect(
      allocate({ overrides: [limit], active: [{ account: "account-b", expiresAt: 260 }] }),
    ).toMatchObject({ value: { reason: "capacity" } });
    const reserve = {
      kind: "reserve",
      at: 120,
      data: { account: "account-a", fraction: 0.4, expires: { kind: "deadline", at: 300 } },
    };
    expect(allocate({ overrides: [reserve] })).toMatchObject({ value: { reason: "unavailable" } });
  });
});
