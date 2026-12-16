import { afterEach, describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime } from "../src/std.js";
import { STAGED_CHUNKS, dropStagedChunks } from "../src/std/claude-transcript-stage.js";

const MAX_STAGED_BYTES = 1_048_576;
const CWD = "/w";
const SESSION = "s1";
const profile = {
  runtime: ACP_RUNTIME_ID,
  account: "acct-a",
  cfg: {
    executable: "claude-acp",
    env: { CLAUDE_CONFIG_DIR: "/scratch/claude-a" },
    transcriptLayout: "claude-project",
  },
};

const makeUserBlocksRow = (uuid: string, blockCount: number, extraFields = ""): string => {
  const blocks = Array.from({ length: blockCount }, () => '{"type":"text","text":"x"}').join(",");
  const tail = extraFields ? `,${extraFields}` : "";
  return `{"type":"user","sessionId":"${SESSION}","cwd":"${CWD}","timestamp":"2026-12-14T10:00:00.000Z","message":{"role":"user","content":[${blocks}]},"uuid":"${uuid}"${tail}}\n`;
};

const runStage = (payload: string, stageId: string, fragBytes = 32_768) => {
  let maxObserved = 0;
  const prev: unknown = Reflect.get(globalThis, "__telar_observe_stage_retained");
  Reflect.set(globalThis, "__telar_observe_stage_retained", (bytes: number) => {
    if (bytes > maxObserved) maxObserved = bytes;
  });
  try {
    let offset = 0;
    let i = 0;
    let last: unknown;
    while (offset < payload.length) {
      const end = Math.min(payload.length, offset + fragBytes);
      const frag = payload.slice(offset, end);
      offset = end;
      const isFinal = offset >= payload.length;
      last = acpRuntime.dispatch("runtime:history", {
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
            hashCap: 262_144,
            maxBytes: fragBytes,
          },
        },
      });
      i += 1;
      if (last === undefined) break;
    }
    return { last, maxObserved };
  } finally {
    if (prev === undefined) Reflect.deleteProperty(globalThis, "__telar_observe_stage_retained");
    else Reflect.set(globalThis, "__telar_observe_stage_retained", prev);
  }
};

afterEach(() => {
  dropStagedChunks([...STAGED_CHUNKS.keys()]);
});

describe("Reopen Round 2: TS scanner late-field budget and handoff", () => {
  it("keeps retained bytes <= 1,048,576 when a 3,000-byte late uuid and isMeta:true follow 320 blocks", () => {
    const rows: string[] = [];
    for (let i = 0; i < 42; i += 1) {
      rows.push(makeUserBlocksRow(`u${i}`, 512));
    }
    rows.push(makeUserBlocksRow("u".repeat(3_000), 320, '"isMeta":true'));
    const payload = rows.join("");

    const { last, maxObserved } = runStage(payload, "r2-late-hidden");
    expect(maxObserved).toBeGreaterThan(0);
    expect(maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    expect(last).toBeDefined();
    const keys: unknown = Reflect.get(Object(last), "keys");
    expect(Reflect.get(Object(keys), "lines")).toBe(43);
  });

  it("transfers scanned blocks in place without simultaneous 320-original + 320-copy overshoot", () => {
    const rows: string[] = [];
    for (let i = 0; i < 42; i += 1) {
      rows.push(makeUserBlocksRow(`u${i}`, 512));
    }
    rows.push(makeUserBlocksRow("u42", 320));
    const payload = rows.join("");

    let maxObserved = 0;
    let latestRetained = 0;
    let maxDuringMap = 0;
    let mapCallsOn320 = 0;
    const prev: unknown = Reflect.get(globalThis, "__telar_observe_stage_retained");
    Reflect.set(globalThis, "__telar_observe_stage_retained", (bytes: number) => {
      latestRetained = bytes;
      if (bytes > maxObserved) maxObserved = bytes;
    });
    const origMap = Array.prototype.map;
    Reflect.set(Array.prototype, "map", function patchedMap<
      U,
    >(this: unknown[], cb: (value: unknown, index: number, array: unknown[]) => U, thisArg?: unknown): U[] {
      const out: U[] = Reflect.apply(origMap, this, [cb, thisArg]);
      if (this.length === 320) {
        mapCallsOn320 += 1;
        const sim = latestRetained + this.length * 48 + out.length * 32;
        if (sim > maxDuringMap) maxDuringMap = sim;
      }
      return out;
    });
    try {
      let offset = 0;
      let i = 0;
      while (offset < payload.length) {
        const end = Math.min(payload.length, offset + 32_768);
        const frag = payload.slice(offset, end);
        offset = end;
        const out: unknown = acpRuntime.dispatch("runtime:history", {
          profile,
          session: SESSION,
          transcript: frag,
          context: {
            cwd: CWD,
            reducer: {
              phase: "stage",
              line: 0,
              stageId: "r2-handoff",
              reset: i === 0,
              final: offset >= payload.length,
              baseOffset: 0,
              hashCap: 262_144,
              maxBytes: 32_768,
            },
          },
        });
        i += 1;
        if (out === undefined) break;
      }
      expect(maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
      expect(mapCallsOn320).toBe(0);
      expect(maxDuringMap).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    } finally {
      Reflect.set(Array.prototype, "map", origMap);
      if (prev === undefined) Reflect.deleteProperty(globalThis, "__telar_observe_stage_retained");
      else Reflect.set(globalThis, "__telar_observe_stage_retained", prev);
    }
  });
});
