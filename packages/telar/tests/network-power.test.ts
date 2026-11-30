import { afterEach, describe, expect, it } from "vitest";
import { PowerError, hostWorldPowers } from "../src/powers.js";

const g = globalThis as Record<string, unknown>;
const setBridge = (fn?: (reqJson: string) => string): void => {
  if (fn) g["__telar_network"] = fn;
  else delete g["__telar_network"];
};

function expectPowerCode(fn: () => unknown, code: string): PowerError {
  try {
    fn();
    expect.unreachable(`expected PowerError(${code})`);
  } catch (err) {
    expect(err).toBeInstanceOf(PowerError);
    expect((err as PowerError).code).toBe(code);
    return err as PowerError;
  }
}

afterEach(() => setBridge());

describe("hostWorldPowers().network", () => {
  it("refuses with GRANT_REFUSED when __telar_network is absent", () => {
    expectPowerCode(
      () => hostWorldPowers().network({ url: "https://example.test/health" }),
      "GRANT_REFUSED",
    );
  });

  it("forwards requests without a grantee field and lowercases response headers", () => {
    let seen: Record<string, unknown> = {};
    setBridge((raw) => {
      seen = JSON.parse(raw) as Record<string, unknown>;
      return JSON.stringify({
        ok: true,
        status: 201,
        headers: { "Content-Type": "application/json", "X-Trace": "t-1" },
        body: '{"ok":true}',
        startedAt: "2026-11-30T10:00:00Z",
        endedAt: "2026-11-30T10:00:01Z",
      });
    });
    const req = {
      url: "https://api.example.test/items",
      method: "POST" as const,
      headers: { Accept: "application/json" },
      body: '{"name":"x"}',
      bearerSecret: "api_token",
      timeoutMs: 2500,
    };
    const resp = hostWorldPowers().network(req);
    expect(seen).toEqual(req);
    expect(seen).not.toHaveProperty("grantee");
    expect(resp).toEqual({
      status: 201,
      headers: { "content-type": "application/json", "x-trace": "t-1" },
      body: '{"ok":true}',
      startedAt: "2026-11-30T10:00:00Z",
      endedAt: "2026-11-30T10:00:01Z",
    });
  });

  it("maps error replies and refuses invalid status or missing timestamps", () => {
    setBridge(() => JSON.stringify({ ok: false, code: "SECRET_NOT_FOUND", message: "missing" }));
    expectPowerCode(
      () => hostWorldPowers().network({ url: "https://api.example.test/x", bearerSecret: "k" }),
      "SECRET_NOT_FOUND",
    );
    const ok = {
      ok: true,
      status: 200,
      headers: {},
      body: "",
      startedAt: "2026-11-30T10:00:00Z",
      endedAt: "2026-11-30T10:00:01Z",
    };
    for (const bad of [
      { ...ok, startedAt: "" },
      { ...ok, endedAt: undefined },
      { ...ok, status: 99 },
      { ...ok, status: 600 },
    ]) {
      setBridge(() => JSON.stringify(bad));
      expectPowerCode(
        () => hostWorldPowers().network({ url: "https://api.example.test/x" }),
        "POWER_ERROR",
      );
    }
  });
});
