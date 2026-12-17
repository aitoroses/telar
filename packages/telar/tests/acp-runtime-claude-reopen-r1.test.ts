import { afterEach, describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime } from "../src/std.js";
import {
  STAGED_CHUNKS,
  dropStagedChunks,
  measureStagedChunkBytes,
} from "../src/std/claude-transcript-stage.js";

const CWD = "/work/seat-1";
const SESSION = "sess-reopen-r1";
const profile = {
  runtime: ACP_RUNTIME_ID,
  account: "acct-a",
  cfg: {
    executable: "claude-acp",
    env: { CLAUDE_CONFIG_DIR: "/scratch/claude-a" },
    transcriptLayout: "claude-project",
  },
};

const rec = (v: unknown): ReadonlyMap<string, unknown> =>
  typeof v === "object" && v !== null ? new Map(Object.entries(v)) : new Map();

const directTexts = (v: unknown): readonly string[] =>
  Array.isArray(v)
    ? v.map((item) => {
        const text = rec(item).get("text");
        return typeof text === "string" ? text : "";
      })
    : [];

const runStageFragmented = (
  text: string,
  stageId: string,
  fragSize: number,
  onAfterFrag?: (fragIdx: number, isFinal: boolean, out: unknown) => void,
): { readonly finalOut: unknown; readonly peakObserved: number; readonly maxBeforeLf: number } => {
  let peakObserved = 0;
  let maxBeforeLf = 0;
  let sawLf = false;
  const prev: unknown = Reflect.get(globalThis, "__telar_observe_stage_retained");
  Reflect.set(globalThis, "__telar_observe_stage_retained", (bytes: number) => {
    if (bytes > peakObserved) peakObserved = bytes;
    if (!sawLf && bytes > maxBeforeLf) maxBeforeLf = bytes;
  });
  try {
    const parts: string[] = [];
    for (let pos = 0; pos < text.length; pos += fragSize)
      parts.push(text.slice(pos, pos + fragSize));
    if (parts.length === 0) parts.push("");
    let finalOut: unknown;
    for (const [i, frag] of parts.entries()) {
      const isFinal = i === parts.length - 1;
      if (frag.includes("\n")) sawLf = true;
      let out: unknown;
      try {
        out = acpRuntime.dispatch("runtime:history", {
          profile,
          session: SESSION,
          transcript: frag,
          context: {
            cwd: CWD,
            reducer: {
              phase: "stage",
              line: 0,
              stageId,
              reset: i === 0,
              final: isFinal,
              baseOffset: 0,
              hashCap: 2_000_000,
              maxBytes: 32_768,
            },
          },
        });
      } catch {
        return { finalOut: undefined, peakObserved, maxBeforeLf };
      }
      onAfterFrag?.(i, isFinal, out);
      if (out === undefined) return { finalOut: undefined, peakObserved, maxBeforeLf };
      finalOut = out;
    }
    return { finalOut, peakObserved, maxBeforeLf };
  } finally {
    if (prev === undefined) Reflect.deleteProperty(globalThis, "__telar_observe_stage_retained");
    else Reflect.set(globalThis, "__telar_observe_stage_retained", prev);
  }
};

const makeManyBlockRow = (count: number, trailingHidden: boolean): string => {
  const blocks = Array.from({ length: count }, () => '{"type":"text","text":"a"}').join(",");
  const tail = trailingHidden ? ',"isMeta":true' : "";
  return `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-many","message":{"role":"user","content":[${blocks}]}${tail}}\n`;
};

afterEach(() => {
  dropStagedChunks([...STAGED_CHUNKS.keys()]);
});

it.each([false, true])(
  "charges each pending row once before and after planning, ranges %s",
  (ranges) => {
    const stageId = "pending-rows";
    const row = makeManyBlockRow(2, false).replaceAll('"text":"a"', '"text":"界"');
    const rowBytes = 16 + 2 * (ranges ? 48 : 3);
    for (let i = 0; i < 3; i += 1) {
      const reducer = {
        phase: "stage",
        line: 0,
        stageId,
        reset: i === 0,
        final: i === 2,
        ...(ranges ? { baseOffset: 0 } : {}),
      };
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        transcript: i === 2 ? "" : row,
        context: { cwd: CWD, reducer },
      });
      const st = STAGED_CHUNKS.get(stageId);
      if (!st) throw new Error("expected staged rows");
      expect(measureStagedChunkBytes(st)).toBe("u-many".length + Math.min(i + 1, 2) * rowBytes);
    }
  },
);

describe("reopen round 1 TS defects (findings 3 and 5)", () => {
  it("finding 3a: bounds scanner descriptors and reports scanner storage before LF on 32,000-block hidden row", () => {
    const hiddenRow = makeManyBlockRow(32_000, true);
    expect(Buffer.byteLength(hiddenRow, "utf8")).toBeLessThan(1_048_576);
    const visibleRow =
      JSON.stringify({
        type: "user",
        sessionId: SESSION,
        cwd: CWD,
        uuid: "u-after",
        message: { role: "user", content: "after-hidden" },
      }) + "\n";
    const transcript = hiddenRow + visibleRow;
    const direct = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      transcript,
      context: { cwd: CWD },
    });
    expect(Array.isArray(direct)).toBe(true);
    expect(directTexts(direct)).toEqual(["after-hidden"]);

    const stageId = "f3-hidden-32k";
    let maxMidMeasure = 0;
    const { finalOut, peakObserved, maxBeforeLf } = runStageFragmented(
      hiddenRow,
      stageId,
      32_768,
      (_i, isFinal) => {
        if (!isFinal) {
          const st = STAGED_CHUNKS.get(stageId);
          if (st) {
            const m = measureStagedChunkBytes(st);
            if (m > maxMidMeasure) maxMidMeasure = m;
          }
        }
      },
    );
    expect(finalOut).toBeDefined();
    expect(maxBeforeLf).toBeGreaterThan(0);
    expect(maxMidMeasure).toBeGreaterThan(0);
    expect(peakObserved).toBeLessThanOrEqual(1_048_576);
    const keys = rec(rec(finalOut).get("keys"));
    expect(keys.get("lines")).toBe(1);
    expect(keys.get("hasVisible")).toBe(false);
  });

  it("finding 3b: bounds scanner descriptors before LF and rejects visible 30,000-block overflow at LF", () => {
    const overflowRow = makeManyBlockRow(30_000, false);
    expect(Buffer.byteLength(overflowRow, "utf8")).toBeLessThan(1_048_576);
    const stageId = "f3-visible-30k";
    let maxMidMeasure = 0;
    const { finalOut, peakObserved, maxBeforeLf } = runStageFragmented(
      overflowRow,
      stageId,
      32_768,
      (_i, isFinal) => {
        if (!isFinal) {
          const st = STAGED_CHUNKS.get(stageId);
          if (st) {
            const m = measureStagedChunkBytes(st);
            if (m > maxMidMeasure) maxMidMeasure = m;
          }
        }
      },
    );
    expect(maxBeforeLf).toBeGreaterThan(0);
    expect(maxMidMeasure).toBeGreaterThan(0);
    expect(peakObserved).toBeLessThanOrEqual(1_048_576);
    expect(finalOut).toBeUndefined();
  });

  it("finding 5: hidden row with lone high surrogate is skipped with direct parity while visible lone surrogate is rejected", () => {
    const hiddenStr = `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-hid-1","isMeta":true,"message":{"role":"user","content":"bad\\uD800"}}\n`;
    const hiddenTrailing = `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-hid-2","message":{"role":"user","content":[{"type":"text","text":"bad\\uD800x"}]},"isMeta":true}\n`;
    const nonTextBlock = `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-nt","message":{"role":"user","content":[{"type":"tool_use","text":"\\uD800"},{"type":"text","text":"ok-after-nontext"}]}}\n`;
    const visibleOk = `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-ok","message":{"role":"user","content":"visible-ok"}}\n`;
    const transcript = hiddenStr + hiddenTrailing + nonTextBlock + visibleOk;

    const direct = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      transcript,
      context: { cwd: CWD },
    });
    expect(Array.isArray(direct)).toBe(true);
    expect(directTexts(direct)).toEqual(["ok-after-nontext", "visible-ok"]);

    for (const fragSize of [13, 32_768]) {
      const stageId = `f5-hidden-${fragSize}`;
      const { finalOut } = runStageFragmented(transcript, stageId, fragSize);
      expect(finalOut).toBeDefined();
      const keys = rec(rec(finalOut).get("keys"));
      expect(keys.get("lines")).toBe(4);
      expect(keys.get("hasVisible")).toBe(true);
      dropStagedChunks([stageId]);
    }

    const visibleBadStr = `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-bad-1","message":{"role":"user","content":"bad\\uD800"}}\n`;
    const visibleBadBlk = `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","uuid":"u-bad-2","message":{"role":"user","content":[{"type":"text","text":"bad\\uD800"}]}}\n`;
    for (const [label, bad] of [
      ["str", visibleBadStr],
      ["blk", visibleBadBlk],
    ] as const) {
      let directBad: unknown;
      try {
        directBad = acpRuntime.dispatch("runtime:history", {
          profile,
          session: SESSION,
          transcript: bad,
          context: { cwd: CWD },
        });
      } catch {
        directBad = undefined;
      }
      expect(directBad).toBeUndefined();
      const { finalOut } = runStageFragmented(bad, `f5-bad-${label}`, 17);
      expect(finalOut).toBeUndefined();
    }
  });
});
