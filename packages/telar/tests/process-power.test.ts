import { afterEach, describe, expect, it } from "vitest";
import { PowerError, hostWorldPowers, type WorldProcessRequest } from "../src/powers.js";

const g = globalThis as Record<string, unknown>;
const setBridge = (fn?: (reqJson: string) => string): void => {
  if (fn) g["__telar_process"] = fn;
  else delete g["__telar_process"];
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

describe("hostWorldPowers().process", () => {
  it("refuses absent bridge, forwards timeoutMs verbatim, and surfaces runner errors", () => {
    expectPowerCode(() => hostWorldPowers().process({ executable: "echo" }), "GRANT_REFUSED");

    const seen: unknown[] = [];
    const ok = {
      ok: true,
      exitCode: 0,
      stdout: "done\n",
      stderr: "",
      startedAt: "2026-12-09T10:00:00Z",
      endedAt: "2026-12-09T10:00:01Z",
    };
    setBridge((raw) => {
      seen.push(JSON.parse(raw));
      return JSON.stringify(ok);
    });

    const withTimeout: WorldProcessRequest = {
      executable: "sleep",
      args: ["10"],
      timeoutMs: 2000,
    };
    const res = hostWorldPowers().process(withTimeout);
    expect(res).toEqual({
      exitCode: 0,
      stdout: "done\n",
      stderr: "",
      startedAt: ok.startedAt,
      endedAt: ok.endedAt,
    });
    const withLargeTimeout: WorldProcessRequest = {
      executable: "sleep",
      args: ["1"],
      timeoutMs: 1e20,
    };
    hostWorldPowers().process(withLargeTimeout);
    expect(seen).toEqual([withTimeout, withLargeTimeout]);

    setBridge(() =>
      JSON.stringify({
        ok: false,
        code: "RUNNER_ERROR",
        message: "process request timeoutMs must be at least 1",
      }),
    );
    expectPowerCode(
      () => hostWorldPowers().process({ executable: "sleep", args: ["10"], timeoutMs: 0 }),
      "RUNNER_ERROR",
    );
  });
});
