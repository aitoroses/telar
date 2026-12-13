import { describe, expect, it } from "vitest";
import type { Profile } from "../src/spec.js";
import { ACP_RUNTIME_ID, acpRuntime, type AcpModelPrice, type AcpRuntimeCfg } from "../src/std.js";

const RATES: AcpModelPrice = { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3.75 };
const BOTH_TTLS = {
  input_tokens: 1000,
  output_tokens: 500,
  cache_read_input_tokens: 2000,
  cache_creation_input_tokens: 3000,
  cache_creation: { ephemeral_5m_input_tokens: 1000, ephemeral_1h_input_tokens: 2000 },
};
const profile = (price: AcpModelPrice): Profile<AcpRuntimeCfg> => ({
  runtime: ACP_RUNTIME_ID,
  account: "acct-1",
  cfg: { executable: "agy", pricing: { "model-a": price } },
});
const outcome = (price: AcpModelPrice, usage: object) =>
  acpRuntime.outcome({
    profile: profile(price),
    session: "sess-1",
    text: "done",
    currentModel: "model-a",
    promptResult: { stopReason: "end_turn", usage },
  });
const since = (price: AcpModelPrice, usage: object) =>
  acpRuntime.since?.(
    profile(price),
    "sess-1",
    "/ws",
    1000,
    `${JSON.stringify({ atMs: 2000, message: { model: "model-a", usage } })}\n`,
  );
const admit = (cacheWrite1h: unknown) =>
  acpRuntime.admitCfg({ executable: "agy", pricing: { m: { ...RATES, cacheWrite1h } } }).ok;

describe("acpRuntime cache-write pricing by TTL", () => {
  it("prices 1-hour cache writes at cacheWrite1h on the turn and in the transcript", () => {
    const price = { ...RATES, cacheWrite1h: 6 };
    const usage = {
      input: 1000,
      output: 500,
      cacheRead: 2000,
      cacheWrite: 3000,
      cacheWrite1h: 2000,
    };
    const turn = outcome(price, BOTH_TTLS);
    expect(turn).toMatchObject({ kind: "done", usage });
    expect(turn.kind === "done" ? turn.costUsd : undefined).toBeCloseTo(0.02685, 10);
    expect(since(price, BOTH_TTLS)).toMatchObject({ usage });
    expect(since(price, BOTH_TTLS)?.costUsd).toBeCloseTo(0.02685, 10);
  });

  it("leaves the cost unknown when 1-hour writes have no cacheWrite1h rate", () => {
    const turn = outcome(RATES, BOTH_TTLS);
    expect(turn).toMatchObject({ kind: "done", usage: { cacheWrite: 3000, cacheWrite1h: 2000 } });
    expect(turn.kind === "done" ? turn.costUsd : 0).toBeUndefined();
    expect(since(RATES, BOTH_TTLS)).toMatchObject({ costUsd: undefined });
  });

  it("prices a row without a TTL breakdown as before", () => {
    const { cache_creation: _, ...flat } = BOTH_TTLS;
    const turn = outcome(RATES, flat);
    expect(turn).not.toHaveProperty("usage.cacheWrite1h", expect.anything());
    expect(turn.kind === "done" ? turn.costUsd : undefined).toBeCloseTo(0.02235, 10);
    const zeroHour = { ...BOTH_TTLS, cache_creation: { ephemeral_5m_input_tokens: 3000 } };
    expect(outcome(RATES, zeroHour)).toMatchObject({
      costUsd: turn.kind === "done" ? turn.costUsd : 0,
    });
  });

  it("admits cacheWrite1h only as a non-negative number", () => {
    expect(admit(6)).toBe(true);
    expect(admit(-1)).toBe(false);
    expect(admit("6")).toBe(false);
  });
});
