import { describe, expect, it } from "vitest";
import { hostWorldPowers } from "../src/spec.js";
import { ACP_RUNTIME_ID, acpRuntime, type AcpRuntimeCfg } from "../src/std.js";

describe("acpRuntime turn deadline", () => {
  it("admits timeoutMs only as an integer from 1000 to 86400000 and passes it to start", () => {
    for (const timeoutMs of [1_000, 86_400_000]) {
      expect(acpRuntime.admitCfg({ executable: "agy", timeoutMs }).ok).toBe(true);
    }
    for (const timeoutMs of [999, 86_400_001, 1_500.5, "5000", 0, -1]) {
      expect(acpRuntime.admitCfg({ executable: "agy", timeoutMs }).ok).toBe(false);
    }
    const seat = {
      installation: "acme",
      seat: "s-000001",
      role: "worker",
      binding: { kind: "all" },
    };
    const start = (cfg: AcpRuntimeCfg) =>
      acpRuntime.dispatch(
        "runtime:start",
        {
          runtime: ACP_RUNTIME_ID,
          session: "new",
          profile: { runtime: ACP_RUNTIME_ID, account: "a", cfg },
          workspace: "/ws",
          prompt: "go",
          seat,
          debts: [],
        },
        hostWorldPowers(),
      );
    expect(start({ executable: "agy", timeoutMs: 7_200_000 })).toMatchObject({
      timeoutMs: 7_200_000,
    });
    expect(start({ executable: "agy" })).not.toHaveProperty("timeoutMs", expect.anything());
  });
});
