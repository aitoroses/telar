import { afterEach, describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime } from "../src/std.js";
import {
  STAGED_CHUNKS,
  dropStagedChunks,
  measureStagedChunkBytes,
} from "../src/std/claude-transcript-stage.js";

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

const runStagedPass = (payload: string, stageId: string, fragBytes: number, lineOffset = 0) => {
  let maxObserved = 0;
  const prev: unknown = Reflect.get(globalThis, "__telar_observe_stage_retained");
  Reflect.set(globalThis, "__telar_observe_stage_retained", (bytes: number) => {
    if (bytes > maxObserved) maxObserved = bytes;
  });
  const sampleLive = () => {
    const st = STAGED_CHUNKS.get(stageId);
    if (!st) return;
    const total = measureStagedChunkBytes(st);
    const scanner = st.scanner;
    let ignoredPages = 0;
    if (scanner) {
      const ignored: unknown = Reflect.get(scanner, "ignored");
      if (typeof ignored === "object" && ignored !== null) {
        const pages: unknown = Reflect.get(ignored, "pages");
        if (Array.isArray(pages)) {
          for (const p of pages) {
            if (p instanceof Uint8Array) ignoredPages += p.byteLength;
          }
        }
      }
    }
    const scannerBytes = scanner ? scanner.retainedBytes() : 0;
    const uncounted = Math.max(0, ignoredPages - scannerBytes);
    const effective = total + uncounted;
    if (effective > maxObserved) maxObserved = effective;
  };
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
            line: lineOffset,
            stageId,
            reset: i === 0,
            final: isFinal,
            baseOffset: 0,
            hashCap: 262_144,
            maxBytes: fragBytes,
          },
        },
      });
      sampleLive();
      i += 1;
      if (last === undefined) break;
    }
    return { last, maxObserved };
  } finally {
    if (prev === undefined) Reflect.deleteProperty(globalThis, "__telar_observe_stage_retained");
    else Reflect.set(globalThis, "__telar_observe_stage_retained", prev);
  }
};

const runFullReduce = (payload: string, stageId: string, fragBytes: number) => {
  const lines = payload.split("\n").filter((l) => l.length > 0);
  let startLine = 0;
  let totalVisible = 0;
  let maxObserved = 0;
  while (startLine < lines.length) {
    const subPayload = `${lines.slice(startLine).join("\n")}\n`;
    const passId = `${stageId}-${startLine}`;
    const { last, maxObserved: passPeak } = runStagedPass(subPayload, passId, fragBytes, startLine);
    maxObserved = Math.max(maxObserved, passPeak);
    expect(last, `stage failed at line=${startLine} frag=${fragBytes}`).toBeDefined();
    let admitted = 0;
    for (;;) {
      const itemsRes = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        transcript: "",
        context: {
          cwd: CWD,
          reducer: {
            phase: "items",
            line: startLine,
            stageId: passId,
            seen: [],
            aliases: {},
            aliasHandles: [],
            localExtLinks: [],
            moreInputs: false,
            maxBytes: 262_144,
          },
        },
      });
      expect(itemsRes).toBeDefined();
      const gotAdmitted = Number(Reflect.get(Object(itemsRes), "admittedLines") ?? 0);
      if (gotAdmitted > 0) admitted = gotAdmitted;
      const items: unknown = Reflect.get(Object(itemsRes), "itemRefs");
      if (Array.isArray(items)) totalVisible += items.length;
      if (Reflect.get(Object(itemsRes), "done") === true) break;
    }
    expect(admitted).toBeGreaterThan(0);
    dropStagedChunks([passId]);
    startLine += admitted;
  }
  return { totalVisible, maxObserved };
};

afterEach(() => {
  dropStagedChunks([...STAGED_CHUNKS.keys()]);
});

describe("Reopen Round 3: TS scanner reservations, fragment independence, and IgnoredParents pages", () => {
  it("F5: honors reservations and yields identical output across 32768 and 31330 byte fragments", () => {
    const rows: string[] = [];
    for (let i = 0; i < 42; i += 1) rows.push(makeUserBlocksRow(`u${i}`, 512));
    rows.push(makeUserBlocksRow("u".repeat(140), 320));
    rows.push(makeUserBlocksRow("z", 1, '"isMeta":true'));
    const payload = rows.join("");

    const res32k = runFullReduce(payload, "r3-f5-32k", 32_768);
    const res31k = runFullReduce(payload, "r3-f5-31k", 31_330);
    expect(res32k.maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    expect(res31k.maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    expect(res32k.totalVisible).toBe(42 * 512 + 320);
    expect(res31k.totalVisible).toBe(res32k.totalVisible);
  });

  it("F5: splits 42-row prefix plus 320 visible blocks with late 3000-byte uuid instead of throwing", () => {
    const rows: string[] = [];
    for (let i = 0; i < 42; i += 1) rows.push(makeUserBlocksRow(`u${i}`, 512));
    rows.push(makeUserBlocksRow("u".repeat(3_000), 320));
    const payload = rows.join("");

    const res = runFullReduce(payload, "r3-f5-late-uuid", 32_768);
    expect(res.maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    expect(res.totalVisible).toBe(42 * 512 + 320);
  });

  it("F6: counts IgnoredParents pages for late nested fields and preserves visible row through handoff", () => {
    const rowsHidden: string[] = [];
    for (let i = 0; i < 42; i += 1) rowsHidden.push(makeUserBlocksRow(`u${i}`, 512));
    rowsHidden.push(
      makeUserBlocksRow("u42", 320, `"extra":[[0]]${" ".repeat(40_000)},"isMeta":true`),
    );
    const resHidden = runFullReduce(rowsHidden.join(""), "r3-f6-hidden", 32_768);
    expect(resHidden.maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    expect(resHidden.totalVisible).toBe(42 * 512);

    const rowsVisible: string[] = [];
    for (let i = 0; i < 42; i += 1) rowsVisible.push(makeUserBlocksRow(`u${i}`, 512));
    const deep = "[".repeat(50_000) + "0" + "]".repeat(50_000);
    rowsVisible.push(makeUserBlocksRow("u42", 320, `"extra":${deep}`));
    const resVisible = runFullReduce(rowsVisible.join(""), "r3-f6-visible", 32_768);
    expect(resVisible.maxObserved).toBeLessThanOrEqual(MAX_STAGED_BYTES);
    expect(resVisible.totalVisible).toBe(42 * 512 + 320);
  });
});
