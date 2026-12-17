import { describe, expect, it } from "vitest";
import { ACP_RUNTIME_ID, acpRuntime } from "../src/std.js";

import { LineScanner } from "../src/std/claude-transcript-scan.js";
import {
  STAGED_CHUNKS,
  dropStagedChunks,
  utf8ByteLen,
  jsonStrUtf8Bytes,
  hasLoneSurrogate,
  sliceUtf8Bounded,
  sliceJsonBounded,
} from "../src/std/claude-transcript-stage.js";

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

const rec = (v: unknown): ReadonlyMap<string, unknown> =>
  typeof v === "object" && v !== null ? new Map(Object.entries(v)) : new Map();

const strArr = (v: unknown): readonly string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];

const strVal = (v: unknown): string => (typeof v === "string" ? v : "");
const numVal = (v: unknown): number => (typeof v === "number" ? v : 0);

const makePaddedRow = (uuid: string, count: number, bytes: number, tag: string): string => {
  const content = Array.from({ length: count }, (_, i) => ({ type: "text", text: `${tag}${i}-` }));
  const encode = () =>
    `${JSON.stringify({
      type: "user",
      sessionId: SESSION,
      cwd: CWD,
      uuid,
      message: { role: "user", content },
    })}\n`;
  const pad = bytes - Buffer.byteLength(encode(), "utf8");
  const per = Math.floor(pad / count);
  for (const [i, blk] of content.entries()) {
    blk.text += "x".repeat(per + (i === 0 ? pad % count : 0));
  }
  const row = encode();
  expect(Buffer.byteLength(row, "utf8")).toBe(bytes);
  return row;
};

const reduceStagedToItems = (row: string, stageId: string, fragSize: number, separate: boolean) => {
  const parts: string[] = [];
  for (let pos = 0; pos < row.length; pos += fragSize) parts.push(row.slice(pos, pos + fragSize));
  if (separate) parts.push("");
  for (const [i, transcript] of parts.entries()) {
    const out = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      transcript,
      context: {
        cwd: CWD,
        reducer: {
          phase: "stage",
          line: 0,
          stageId,
          reset: i === 0,
          final: i === parts.length - 1,
          maxBytes: 200_000,
          hashCap: 210_000,
        },
      },
    });
    expect(out).toMatchObject({ phase: "stage", accepted: true });
  }
  const pool: string[] = [];
  for (;;) {
    const itemsOut = rec(
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        transcript: "",
        context: {
          cwd: CWD,
          reducer: { phase: "items", line: 0, stageId, seen: [], aliases: {}, maxBytes: 200_000 },
        },
      }),
    );
    pool.push(...strArr(itemsOut.get("itemPool")));
    if (itemsOut.get("done") === true) break;
  }
  let changeCount = 0;
  let inlineChanges: unknown[] = [];
  for (;;) {
    const red = rec(
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        transcript: "",
        context: {
          cwd: CWD,
          reducer: {
            phase: "reduce",
            line: 0,
            nextOrder: 0,
            stageId,
            seen: [],
            aliases: {},
            items: {},
            maxBytes: 200_000,
            hashCap: 200_000,
          },
        },
      }),
    );
    pool.push(...strArr(red.get("deltaPool")));
    if (red.get("done") === true) {
      changeCount = numVal(red.get("changeCount"));
      const rawInline = red.get("changes");
      inlineChanges = Array.isArray(rawInline) ? rawInline : [];
      break;
    }
  }
  if (inlineChanges.length === changeCount) return inlineChanges;
  const rebuilt = new Map<
    number,
    { id: string; order: number; revision: number; role: string; text: string }
  >();
  for (;;) {
    const pull = rec(
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        transcript: "",
        context: { cwd: CWD, reducer: { phase: "pull", line: 0, stageId, maxBytes: 200_000 } },
      }),
    );
    const rawChunks = pull.get("chunks");
    const chunks = Array.isArray(rawChunks) ? rawChunks : [];
    for (const rawCh of chunks) {
      const ch = rec(rawCh);
      const rawId = strVal(ch.get("id"));
      const role = strVal(ch.get("role"));
      const prefix = strVal(ch.get("anchorPrefix"));
      const idx = numVal(ch.get("anchorIdx"));
      const slot = numVal(ch.get("slot"));
      const id =
        rawId.length > 0
          ? rawId
          : `${role}:${prefix ? `${prefix}:` : ""}${pool[idx] ?? ""}:${slot}`;
      const chIndex = numVal(ch.get("index"));
      const text = strVal(ch.get("text"));
      const cur = rebuilt.get(chIndex);
      if (cur) cur.text += text;
      else
        rebuilt.set(chIndex, {
          id,
          order: numVal(ch.get("order")),
          revision: numVal(ch.get("revision")),
          role,
          text,
        });
    }
    if (pull.get("done") === true) break;
  }
  return [...rebuilt.entries()].toSorted((a, b) => a[0] - b[0]).map(([, entry]) => entry);
};

it("counts raw and JSON bytes across runs, controls and unmatched UTF-16 halves", () => {
  const ascii = Array.from({ length: 128 }, (_, i) => String.fromCharCode(i)).join("");
  for (const text of [
    ascii,
    "a漢é🙂".repeat(12),
    "漢".repeat(512),
    "é".repeat(256),
    "\ud800🙂",
    "🙂\udc00",
    "x\r\n".repeat(128),
    'x"\\\t\n',
  ]) {
    expect(utf8ByteLen(text)).toBe(Buffer.byteLength(text));
    expect(jsonStrUtf8Bytes(text)).toBe(Buffer.byteLength(JSON.stringify(text)));
    expect(hasLoneSurrogate(text)).toBe(Buffer.from(text).toString("utf8") !== text);
    for (const end of [0, 1, 2, text.length - 1, text.length]) {
      expect(utf8ByteLen(text, 0, end)).toBe(Buffer.byteLength(text.slice(0, end)));
    }
    let pos = 0,
      raw = 0,
      json = 0;
    for (const ch of text) {
      pos += ch.length;
      raw += Buffer.byteLength(ch);
      json += Buffer.byteLength(JSON.stringify(ch)) - 2;
      if (pos < 8 || pos === text.length) {
        expect(sliceUtf8Bounded(text, 0, raw)).toBe(pos);
        expect(sliceJsonBounded(text, 0, json)).toEqual({ end: pos, used: json });
      }
    }
  }
});

it("charges complete UTF-8 characters and produces the same digest across every fragment boundary", () => {
  const content = 'aé漢🙂\n"\\ß';
  const row = JSON.stringify({
    type: "user",
    uuid: "row",
    sessionId: SESSION,
    cwd: CWD,
    message: { role: "user", content },
  });
  const scan = (chunks: readonly string[], remaining: number) => {
    const scanner = new LineScanner(SESSION, CWD, 7);
    const allowance = { remaining, used: 0 };
    const accepted = chunks.every((piece) => scanner.feed(piece, allowance));
    return { accepted, allowance, pos: scanner.currentBytePos(), result: scanner.finish(1) };
  };
  const bytes = Buffer.byteLength(content);
  const expected = scan([row], bytes);
  expect(expected).toMatchObject({
    accepted: true,
    allowance: { used: bytes, remaining: 0 },
    pos: 7 + Buffer.byteLength(row),
    result: {
      blocks: [{ decodedBytes: bytes, escapedBytes: Buffer.byteLength(JSON.stringify(content)) }],
    },
  });
  for (let split = 0; split <= row.length; split += 1) {
    expect(scan([row.slice(0, split), row.slice(split)], bytes)).toEqual(expected);
  }
  let used = 0;
  for (const cp of content) {
    const width = Buffer.byteLength(cp);
    for (let rest = 0; rest < width; rest += 1) {
      expect(scan([row], used + rest)).toMatchObject({
        accepted: false,
        allowance: { used, remaining: rest },
        result: null,
      });
    }
    used += width;
  }
});

it("matches single-unit scanning for long runs, escaped delimiters and incomplete escapes", () => {
  const session = "α漢🙂";
  const prefix = JSON.stringify({
    type: "user",
    uuid: "字".repeat(512),
    sessionId: session,
    cwd: CWD,
    message: { role: "user", content: "" },
  }).slice(0, -3);
  const escapes = String.raw`\n\b\f\r\t\"\\`.repeat(300);
  const scan = (chunks: Iterable<string>, remaining: number) => {
    const scanner = new LineScanner(session, CWD, 7);
    const allowance = { remaining, used: 0 };
    let accepted = true;
    for (const piece of chunks) {
      if (!scanner.feed(piece, allowance)) {
        accepted = false;
        break;
      }
    }
    return { accepted, allowance, pos: scanner.currentBytePos(), result: scanner.finish(1) };
  };
  for (const suffix of ['漢é🙂"', '\\u0041\\/"', '\\x"', "\\", '\u001f"']) {
    const row = prefix + escapes + suffix + "}}";
    for (const budget of [7, 8, 2047, 2048, 2100, 2102, 4096]) {
      const expected = scan(row.split(""), budget);
      if (budget === 4096)
        expect(expected.result !== null).toBe(
          suffix.endsWith('🙂"') || suffix.startsWith("\\u0041"),
        );
      expect(scan([row], budget)).toEqual(expected);
      const cut = prefix.length + 4095;
      expect(scan([row.slice(0, cut), row.slice(cut)], budget)).toEqual(expected);
    }
  }
});

describe("acpRuntime claude-project history LF retention boundaries", () => {
  it("counts partial UTF-8 lines across split pairs, deferred CR and LF without counting a completed row", () => {
    const stageId = "line-byte-count";
    const parts = [
      '{"text":"字',
      "\uD83D",
      "\uDE00",
      '"}',
      "\r",
      "\n{",
      "\r",
      " ",
      "}\n",
      "{}",
      "\r",
      "",
    ];
    try {
      for (const [i, transcript] of parts.entries()) {
        const out = acpRuntime.dispatch("runtime:history", {
          profile,
          session: SESSION,
          transcript,
          context: {
            cwd: CWD,
            reducer: {
              phase: "stage",
              line: 0,
              stageId,
              reset: i === 0,
              final: i === parts.length - 1,
              maxBytes: 200_000,
              hashCap: 210_000,
            },
          },
        });
        expect(out).toMatchObject({ phase: "stage", accepted: true });
        const st = STAGED_CHUNKS.get(stageId);
        if (i === parts.length - 1) {
          expect(st).toBeUndefined();
          continue;
        }
        if (!st) throw new Error(`stage disappeared after fragment ${i}`);
        expect(st.curLineBytes).toBe(Buffer.byteLength(st.curLine, "utf8"));
      }
    } finally {
      dropStagedChunks([stageId]);
    }
  });

  it("stages all 32 final LF lengths (1048545..1048576) with separate Final within cap and matches direct reduction", () => {
    const uuid = "字".repeat(1_000);
    let peak = 0;
    let live = 0;
    const prev: unknown = Reflect.get(globalThis, "__telar_observe_stage_retained");
    Reflect.set(globalThis, "__telar_observe_stage_retained", (n: number) => {
      live = n;
      if (n > peak) peak = n;
    });
    try {
      for (let bytes = 1_048_545; bytes <= 1_048_576; bytes += 1) {
        const isEdge = bytes === 1_048_545 || bytes === 1_048_546 || bytes === 1_048_576;
        const row = makePaddedRow(uuid, isEdge ? 500 : 2, bytes, "a");
        if (isEdge) {
          const staged = reduceStagedToItems(row, `lf-${bytes}`, 160_000, true);
          const direct = acpRuntime.dispatch("runtime:history", {
            profile,
            session: SESSION,
            context: { cwd: CWD },
            transcript: row,
          });
          expect(staged).toEqual(direct);
        } else {
          const parts: string[] = [];
          for (let pos = 0; pos < row.length; pos += 160_000)
            parts.push(row.slice(pos, pos + 160_000));
          parts.push("");
          const stageId = `lf-${bytes}`;
          for (const [i, transcript] of parts.entries()) {
            const out = acpRuntime.dispatch("runtime:history", {
              profile,
              session: SESSION,
              transcript,
              context: {
                cwd: CWD,
                reducer: {
                  phase: "stage",
                  line: 0,
                  stageId,
                  reset: i === 0,
                  final: i === parts.length - 1,
                  maxBytes: 200_000,
                  hashCap: 210_000,
                },
              },
            });
            expect(out).toMatchObject({ phase: "stage", accepted: true });
          }
          acpRuntime.dispatch("runtime:history", {
            profile,
            session: SESSION,
            transcript: "",
            context: { cwd: CWD, reducer: { phase: "drop", stageIds: [stageId], line: 0 } },
          });
        }
      }
      expect(live).toBe(0);
      expect(peak).toBeGreaterThan(1_040_000);
      expect(peak).toBeLessThanOrEqual(1_048_576);
    } finally {
      Reflect.set(globalThis, "__telar_observe_stage_retained", prev);
    }
  });
});
