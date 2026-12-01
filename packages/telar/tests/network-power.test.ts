import { afterEach, describe, expect, it } from "vitest";
import { PowerError, hostWorldPowers } from "../src/powers.js";

const g = globalThis as Record<string, unknown>;
const setBridge = (fn?: (reqJson: string) => string): void => {
  if (fn) g["__telar_network"] = fn;
  else delete g["__telar_network"];
};

function expectPowerCode(fn: () => unknown, code: string): void {
  try {
    fn();
    expect.unreachable(`expected PowerError(${code})`);
  } catch (err) {
    if (!(err instanceof PowerError)) expect.unreachable(`expected PowerError, got ${String(err)}`);
    expect(err.code).toBe(code);
  }
}

afterEach(() => setBridge());

describe("hostWorldPowers().network", () => {
  it("refuses absent bridge, forwards request without grantee, and lowercases headers", () => {
    expectPowerCode(
      () => hostWorldPowers().network({ url: "https://example.test/health" }),
      "GRANT_REFUSED",
    );
    let seen: unknown;
    const ok = {
      ok: true,
      status: 201,
      headers: { "Content-Type": "application/json", "X-Trace": "t-1" },
      body: '{"ok":true}',
      startedAt: "2026-11-30T10:00:00Z",
      endedAt: "2026-11-30T10:00:01Z",
    };
    setBridge((raw) => ((seen = JSON.parse(raw)), JSON.stringify(ok)));
    const req = {
      url: "https://api.example.test/items",
      method: "POST" as const,
      headers: { Accept: "application/json" },
      body: '{"name":"x"}',
      bearerSecret: "env:API_TOKEN",
      timeoutMs: 2500,
    };
    const resp = hostWorldPowers().network(req);
    expect(seen).toEqual(req);
    expect(seen).not.toHaveProperty("grantee");
    expect(resp).toEqual({
      status: 201,
      headers: { "content-type": "application/json", "x-trace": "t-1" },
      body: '{"ok":true}',
      startedAt: ok.startedAt,
      endedAt: ok.endedAt,
    });

    setBridge(() =>
      JSON.stringify({ ok: false, code: "SECRET_NOT_GRANTED", message: "not granted" }),
    );
    expectPowerCode(
      () =>
        hostWorldPowers().network({
          url: "https://api.example.test/x",
          bearerSecret: "env:API_TOKEN",
        }),
      "SECRET_NOT_GRANTED",
    );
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
