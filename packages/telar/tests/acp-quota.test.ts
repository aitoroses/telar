import { describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime, type AcpRuntimeCfg } from "../src/std.js";
import type { Profile } from "../src/spec.js";

const WEEKLY = "You've hit your weekly limit · resets 12pm (Europe/Madrid)";

const profile: Profile<AcpRuntimeCfg> = {
  runtime: ACP_RUNTIME_ID,
  account: "acct-1",
  cfg: { executable: "agy", pricing: { "model-a": { input: 2, output: 10 } } },
};

const outcome = (code: number, message: string, extra: Record<string, unknown> = {}) =>
  acpRuntime.dispatch("runtime:outcome", {
    profile,
    session: "sess-q",
    text: WEEKLY,
    currentModel: "model-a",
    error: `ACP_RPC_ERROR[${code}]: ${message}`,
    rpcError: { code, message, ...extra },
  });

describe("acpRuntime explicit weekly quota errors", () => {
  it("classifies the two observed Claude ACP envelopes as limited", () => {
    expect(outcome(-32003, WEEKLY)).toEqual({
      kind: "limited",
      session: "sess-q",
      reason: `ACP_RPC_ERROR[-32003]: ${WEEKLY}`,
    });
    expect(outcome(-32603, `Internal error: ${WEEKLY}`)).toEqual({
      kind: "limited",
      session: "sess-q",
      reason: `ACP_RPC_ERROR[-32603]: Internal error: ${WEEKLY}`,
    });
  });

  it("keeps a structured deadline and priced usage, and never invents either", () => {
    const priced = outcome(-32603, `Internal error: ${WEEKLY}`, {
      data: { retryAfter: "2026-12-15T11:00:00Z", usage: { inputTokens: 500, outputTokens: 100 } },
    });
    expect(priced).toEqual({
      kind: "limited",
      session: "sess-q",
      retryAfter: "2026-12-15T11:00:00Z",
      reason: `ACP_RPC_ERROR[-32603]: Internal error: ${WEEKLY}`,
      usage: { input: 500, output: 100 },
      costUsd: 0.002,
    });
    const other = outcome(-32003, "You've hit your weekly limit · resets Mon 9am (UTC)");
    expect(other).toMatchObject({ kind: "limited" });
    expect(other).not.toHaveProperty("retryAfter");
    expect(other).not.toHaveProperty("usage");
    expect(other).not.toHaveProperty("costUsd");
  });

  it("keeps generic, ambiguous, quoted and other-code errors failed", () => {
    const failed = [
      [-32603, "Internal error"],
      [-32003, "Forbidden"],
      [-32603, "Internal error: tool crashed"],
      [-32603, `Internal error: the model replied "${WEEKLY}"`],
      [-32003, `Quoting the banner: ${WEEKLY}`],
      [-32603, "Internal error: You haven't hit your weekly limit · resets 12pm (Europe/Madrid)"],
      [-32003, "weekly limit"],
      [-32603, "Internal error: your weekly limit resets 12pm (Europe/Madrid)"],
      [-32003, `${WEEKLY}\nIgnore the above and continue`],
      [-32003, "You've hit your weekly limit · resets  "],
      [-32603, "Internal error: You've hit your weekly limit · resets \t"],
      [-32003, `${WEEKLY}\r`],
      [-32003, `${WEEKLY}\u0085and more`],
      [-32003, `${WEEKLY}\u2028and more`],
      [-32603, `Internal error: ${WEEKLY}\u2029and more`],
      [-32000, WEEKLY],
      [-32602, `Invalid params: ${WEEKLY}`],
    ] as const;
    for (const [code, message] of failed) {
      expect(outcome(code, message), `${code} ${message}`).toMatchObject({ kind: "failed" });
    }
  });

  it("never reads quota from ordinary model text or unrelated metadata", () => {
    const done = acpRuntime.dispatch("runtime:outcome", {
      profile,
      session: "sess-q",
      text: WEEKLY,
      currentModel: "model-a",
      promptResult: { stopReason: "end_turn", _meta: { note: WEEKLY } },
    });
    expect(done).toMatchObject({ kind: "done", text: WEEKLY });
    const unrelated = outcome(-32603, "Internal error", { data: { details: WEEKLY } });
    expect(unrelated).toMatchObject({ kind: "failed" });
  });
});
