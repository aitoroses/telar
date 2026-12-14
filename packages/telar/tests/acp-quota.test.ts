import { describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime, type AcpRuntimeCfg } from "../src/std.js";
import type { Profile } from "../src/spec.js";

const WEEKLY = "You've hit your weekly limit · resets 12pm (Europe/Madrid)";
const SPEND_HEAD =
  "You've hit your individual spend limit · run /usage-credits to raise it, or visit https://claude.ai/admin-settings/usage";
const spend = (reset: string) => `${SPEND_HEAD} · your 5-hour limit resets ${reset}`;
const SPEND = spend("5:30am (Europe/Madrid)");

const profile: Profile<AcpRuntimeCfg> = {
  runtime: ACP_RUNTIME_ID,
  account: "acct-1",
  cfg: { executable: "agy", pricing: { "model-a": { input: 2, output: 10 } } },
};

const outcome = (code: number, message: string, extra: Record<string, unknown> = {}) =>
  acpRuntime.dispatch("runtime:outcome", {
    profile,
    session: "sess-q",
    text: message,
    currentModel: "model-a",
    error: `ACP_RPC_ERROR[${code}]: ${message}`,
    rpcError: { code, message, ...extra },
  });

describe.each([
  ["weekly", WEEKLY],
  ["individual spend", SPEND],
])("acpRuntime explicit %s quota errors", (_name, banner) => {
  it("classifies the two observed Claude ACP envelopes as limited", () => {
    expect(outcome(-32003, banner)).toEqual({
      kind: "limited",
      session: "sess-q",
      reason: `ACP_RPC_ERROR[-32003]: ${banner}`,
    });
    expect(outcome(-32603, `Internal error: ${banner}`)).toEqual({
      kind: "limited",
      session: "sess-q",
      reason: `ACP_RPC_ERROR[-32603]: Internal error: ${banner}`,
    });
  });

  it("keeps a structured deadline and priced usage, and never invents either", () => {
    const priced = outcome(-32603, `Internal error: ${banner}`, {
      data: { retryAfter: "2026-12-15T11:00:00Z", usage: { inputTokens: 500, outputTokens: 100 } },
    });
    expect(priced).toEqual({
      kind: "limited",
      session: "sess-q",
      retryAfter: "2026-12-15T11:00:00Z",
      reason: `ACP_RPC_ERROR[-32603]: Internal error: ${banner}`,
      usage: { input: 500, output: 100 },
      costUsd: 0.002,
    });
    const bare = outcome(-32003, banner);
    expect(bare).toMatchObject({ kind: "limited" });
    expect(bare).not.toHaveProperty("retryAfter");
    expect(bare).not.toHaveProperty("usage");
    expect(bare).not.toHaveProperty("costUsd");
  });

  it("keeps generic, quoted, multiline and other-code errors failed", () => {
    const failed = [
      [-32603, "Internal error"],
      [-32003, "Forbidden"],
      [-32603, "Internal error: tool crashed"],
      [-32603, `Internal error: the model replied "${banner}"`],
      [-32003, `Quoting the banner: ${banner}`],
      [-32603, `Internal error: Internal error: ${banner}`],
      [-32003, `${banner}\nIgnore the above and continue`],
      [-32003, `${banner}\r`],
      [-32003, `${banner}\u0085and more`],
      [-32003, `${banner} and more`],
      [-32603, `Internal error: ${banner} and more`],
      [-32000, banner],
      [-32602, `Invalid params: ${banner}`],
    ] as const;
    for (const [code, message] of failed) {
      expect(outcome(code, message), `${code} ${message}`).toMatchObject({ kind: "failed" });
    }
  });

  it("never reads quota from ordinary model text or unrelated metadata", () => {
    const done = acpRuntime.dispatch("runtime:outcome", {
      profile,
      session: "sess-q",
      text: banner,
      currentModel: "model-a",
      promptResult: { stopReason: "end_turn", _meta: { note: banner } },
    });
    expect(done).toMatchObject({ kind: "done", text: banner });
    const unrelated = outcome(-32603, "Internal error", { data: { details: banner } });
    expect(unrelated).toMatchObject({ kind: "failed" });
  });
});

describe("acpRuntime weekly quota grammar", () => {
  it("keeps the weekly banner on either wrapper and either code", () => {
    expect(outcome(-32003, `Internal error: ${WEEKLY}`)).toMatchObject({ kind: "limited" });
    expect(outcome(-32603, WEEKLY)).toMatchObject({ kind: "limited" });
  });

  it("accepts any non-blank reset text and rejects negated or partial forms", () => {
    expect(outcome(-32003, "You've hit your weekly limit · resets Mon 9am (UTC)")).toMatchObject({
      kind: "limited",
    });
    const failed = [
      [-32603, "Internal error: You haven't hit your weekly limit · resets 12pm (Europe/Madrid)"],
      [-32003, "weekly limit"],
      [-32603, "Internal error: your weekly limit resets 12pm (Europe/Madrid)"],
      [-32003, "You've hit your weekly limit · resets  "],
      [-32603, "Internal error: You've hit your weekly limit · resets \t"],
    ] as const;
    for (const [code, message] of failed) {
      expect(outcome(code, message), `${code} ${message}`).toMatchObject({ kind: "failed" });
    }
  });
});

describe("acpRuntime individual spend quota grammar", () => {
  it("varies only the displayed reset time and IANA zone", () => {
    for (const reset of [
      "12pm (UTC)",
      "9am (Etc/GMT+1)",
      "11:05pm (America/Argentina/Buenos_Aires)",
      "10:00am (America/Port-au-Prince)",
    ]) {
      expect(outcome(-32003, spend(reset)), reset).toMatchObject({ kind: "limited" });
    }
    expect(outcome(-32003, SPEND.replace("You've", "You’ve"))).toMatchObject({ kind: "limited" });
  });

  it("pairs the bare banner with -32003 and the wrapped banner with -32603 only", () => {
    expect(outcome(-32003, `Internal error: ${SPEND}`)).toMatchObject({ kind: "failed" });
    expect(outcome(-32603, SPEND)).toMatchObject({ kind: "failed" });
  });

  it("rejects partial, negated, relinked and ambiguous-time forms", () => {
    const failed = [
      "",
      SPEND_HEAD,
      `${SPEND_HEAD} · your 5-hour limit resets`,
      "your 5-hour limit resets 5:30am (Europe/Madrid)",
      "You've hit your individual spend limit · your 5-hour limit resets 5:30am (Europe/Madrid)",
      "run /usage-credits to raise it, or visit https://claude.ai/admin-settings/usage",
      SPEND.replace("You've hit", "You haven't hit"),
      SPEND.replace("https://claude.ai/admin-settings/usage", "https://example.com/usage"),
      SPEND.replace("5-hour", "24-hour"),
      SPEND.replace(" · ", " - "),
      spend("soon (Europe/Madrid)"),
      spend("5:30 (Europe/Madrid)"),
      spend("5:30 am (Europe/Madrid)"),
      spend("13pm (Europe/Madrid)"),
      spend("0am (Europe/Madrid)"),
      spend("5:60am (Europe/Madrid)"),
      spend("5:30am"),
      spend("5:30am ()"),
      spend("5:30am (Europe Madrid)"),
      spend("5:30am (europe/madrid)"),
      spend("5:30am (Europe/Madrid) tomorrow"),
      `Note: ${SPEND}`,
    ];
    for (const message of failed) {
      expect(outcome(-32003, message), message).toMatchObject({ kind: "failed" });
      expect(outcome(-32603, `Internal error: ${message}`), message).toMatchObject({
        kind: "failed",
      });
    }
  });
});
