import { describe, expect, it } from "vitest";
import { defineRuntime, hostWorldPowers } from "../src/spec.js";
import { acpRuntime } from "../src/std.js";

describe("runtime:start debts", () => {
  it("hands runtime:start the seat's debts and refuses a malformed debts array", () => {
    const seen: unknown[] = [];
    const recording = defineRuntime({
      id: "acme/runtime/debts/1",
      modes: ["turn"],
      cfg: acpRuntime.cfg,
      start: ({ profile, debts }) => {
        seen.push(debts);
        return { transport: "acp", executable: profile.cfg.executable };
      },
      outcome: () => ({ kind: "failed", reason: "unused" }),
    });
    const start = (debts: unknown) =>
      recording.dispatch(
        "runtime:start",
        {
          runtime: recording.id,
          session: "new",
          profile: { runtime: recording.id, account: "a", cfg: { executable: "agy" } },
          workspace: "/ws",
          prompt: "go",
          seat: {
            installation: "acme",
            seat: "s-000001",
            role: "worker",
            binding: { kind: "all" },
          },
          ...(debts === undefined ? {} : { debts }),
        },
        hostWorldPowers(),
      );
    const owed = { case: "c-000001", role: "worker", shape: "result", message: "m-000001" };
    start([owed]);
    start([]);
    expect(seen).toEqual([[owed], []]);
    for (const bad of [undefined, "[]", [{ case: "c-000001", role: "worker" }]]) {
      expect(() => start(bad)).toThrow(
        expect.objectContaining({
          name: "RuntimeError",
          code: "INVALID_INPUT",
          message: "runtime:start requires a debts array",
        }),
      );
    }
    expect(seen).toHaveLength(2);
  });
});
