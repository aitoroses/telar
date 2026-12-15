import { describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime } from "../src/std.js";

const CWD = "/work/seat-1";
const SESSION = "sess-1";
const profile = {
  runtime: ACP_RUNTIME_ID,
  account: "acct-a",
  cfg: {
    executable: "claude-acp",
    env: { CLAUDE_CONFIG_DIR: "/scratch/claude-a" },
    transcriptLayout: "claude-project",
  },
};

function record(out: unknown): out is Record<string, unknown> {
  return typeof out === "object" && out !== null;
}

describe("staged assistant history", () => {
  it.each([
    [1, 1_048_573, false],
    [1, 1_048_574, false],
    [1, 1_048_575, false],
    [1, 1_048_576, false],
    [2, 1_043_191, false],
    [2, 1_048_576, false],
    [500, 1_048_576, false],
    [500, 1_048_576, true],
  ] as const)(
    "delivers %i blocks in %i bytes with a pre-existing alias of %s",
    (count, target, known) => {
      const uuid = count === 1 ? "z" : "字".repeat(1_000);
      const alias = "u:" + uuid;
      const primary =
        count === 1
          ? "m"
          : count === 2 && target === 1_048_576
            ? "u:" + "界".repeat(1_000)
            : undefined;
      const aliases = known ? { [alias]: alias } : {};
      const stageId = "alias-" + count + "-" + String(known);
      const content = Array.from({ length: count }, (_, i) => ({
        type: "text",
        text: "a" + i + "-",
      }));
      const encode = () =>
        JSON.stringify({
          sessionId: SESSION,
          cwd: CWD,
          type: "assistant",
          uuid,
          message: {
            role: "assistant",
            id: primary,
            content: count === 1 ? content[0]?.text : content,
          },
        }) + "\n";
      const space = target - Buffer.byteLength(encode());
      for (const [i, block] of content.entries()) {
        block.text += "x".repeat(Math.floor(space / count) + (i < space % count ? 1 : 0));
      }
      const row = encode();
      expect(Buffer.byteLength(row)).toBe(target);
      const run = (input: Record<string, unknown>, transcript = "") => {
        const out: unknown = acpRuntime.dispatch("runtime:history", {
          profile,
          session: SESSION,
          transcript,
          context: { cwd: CWD, reducer: { line: 0, stageId, maxBytes: 200_000, ...input } },
        });
        if (!record(out)) throw new Error("expected reducer output");
        return out;
      };
      for (let pos = 0; pos < row.length; pos += 160_000) {
        run(
          { phase: "stage", reset: pos === 0, final: false, hashCap: 200_000 },
          row.slice(pos, pos + 160_000),
        );
      }
      run({ phase: "stage", reset: false, final: true });
      const items = run({ phase: "items", aliases, seen: [] });
      expect(items["itemRefs"]).toHaveLength(count);
      const delta: Record<string, string> = {};
      let done = false;
      for (let i = 0; i < 32 && !done; i += 1) {
        const result = run({
          phase: "reduce",
          aliases,
          seen: [],
          items: {},
          nextOrder: 0,
          hashCap: 200_000,
          maxBytes: 60_000,
        });
        if (record(result["aliasDelta"])) Object.assign(delta, result["aliasDelta"]);
        done = result["done"] === true;
        if (done) expect(result["changeCount"]).toBe(count);
      }
      expect(done).toBe(true);
      if (primary) {
        const anchor = "m:" + primary;
        expect(delta).toEqual({ [alias]: anchor, [anchor]: anchor, ["um:" + uuid]: primary });
      } else {
        expect(delta).toEqual(known ? {} : { [alias]: alias });
      }
      const actual = new Map<number, string>();
      for (let i = 0; i < 32; i += 1) {
        const result = run({ phase: "pull" });
        const chunks: unknown = result["chunks"];
        if (!Array.isArray(chunks)) throw new Error("expected history chunks");
        for (const chunk of chunks as unknown[]) {
          if (
            !record(chunk) ||
            typeof chunk["slot"] !== "number" ||
            typeof chunk["text"] !== "string"
          )
            throw new Error("invalid history chunk");
          const slot = chunk["slot"];
          actual.set(slot, (actual.get(slot) ?? "") + chunk["text"]);
        }
        if (result["done"] === true) break;
      }
      expect(actual.size).toBe(count);
      for (const [i, block] of content.entries()) expect(actual.get(i)).toBe(block.text);
    },
  );
});
