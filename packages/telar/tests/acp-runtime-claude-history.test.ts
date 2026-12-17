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
type Row = Record<string, unknown> | string;
const body = (rows: readonly Row[]) =>
  rows.map((r) => (typeof r === "string" ? r : JSON.stringify(r))).join("\n") + "\n";
const history = (rows: readonly Row[], over: Record<string, unknown> = {}) =>
  acpRuntime.dispatch("runtime:history", {
    profile,
    session: SESSION,
    context: { cwd: CWD },
    transcript: rows.length === 0 ? "" : body(rows),
    ...over,
  });
const base = { sessionId: SESSION, cwd: CWD, timestamp: "2026-12-14T10:00:00.000Z" };
const user = (uuid: string, content: unknown, extra: Record<string, unknown> = {}) => ({
  ...base,
  type: "user",
  uuid,
  message: { role: "user", content },
  ...extra,
});
const said = (uuid: string, id: string, block: unknown, extra: Record<string, unknown> = {}) => ({
  ...base,
  type: "assistant",
  uuid,
  message: { id, role: "assistant", model: "model-a", content: [block] },
  ...extra,
});
const text = (t: string) => ({ type: "text", text: t });
const view = (items: unknown) =>
  (Array.isArray(items) ? items : []).map((x: unknown) =>
    typeof x === "object" && x !== null
      ? ["id", "order", "revision", "role", "text"].map((k) =>
          new Map<string, unknown>(Object.entries(x)).get(k),
        )
      : x,
  );
const refused = (rows: readonly Row[], over: Record<string, unknown> = {}) =>
  expect(() => history(rows, over)).toThrow(/INVALID_HISTORY|not valid/);

interface LocalIndex {
  line: number;
  nextOrder: number;
  readonly seen: Set<string>;
  readonly aliases: Map<string, string>;
  readonly items: Map<
    string,
    { readonly order: number; readonly hash: string; readonly owner: string }
  >;
}
const emptyIndex = (): LocalIndex => ({
  line: 0,
  nextOrder: 0,
  seen: new Set(),
  aliases: new Map(),
  items: new Map(),
});
interface KeysOut {
  readonly phase: "keys";
  readonly lines: number;
  readonly hasVisible: boolean;
  readonly replayKeys: readonly string[];
  readonly aliasKeys: readonly string[];
}
interface ItemsOut {
  readonly phase: "items";
  readonly itemKeys: readonly string[];
  readonly itemPool?: readonly string[] | undefined;
}
interface ReduceOut {
  readonly phase: "reduce";
  readonly line: number;
  readonly nextOrder: number;
  readonly seenDelta: readonly string[];
  readonly aliasDelta: Readonly<Record<string, string>>;
  readonly itemDelta: Readonly<
    Record<string, { readonly order: number; readonly hash: string; readonly owner: string }>
  >;
  readonly changes: readonly unknown[];
}
const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const isKeysOut = (v: unknown): v is KeysOut =>
  isObj(v) &&
  v["phase"] === "keys" &&
  typeof v["hasVisible"] === "boolean" &&
  Array.isArray(v["replayKeys"]) &&
  Array.isArray(v["aliasKeys"]);
const isItemsOut = (v: unknown): v is ItemsOut =>
  isObj(v) && v["phase"] === "items" && Array.isArray(v["itemKeys"]);
const isReduceOut = (v: unknown): v is ReduceOut =>
  isObj(v) &&
  v["phase"] === "reduce" &&
  typeof v["line"] === "number" &&
  typeof v["nextOrder"] === "number" &&
  Array.isArray(v["seenDelta"]) &&
  isObj(v["aliasDelta"]) &&
  isObj(v["itemDelta"]) &&
  Array.isArray(v["changes"]);
const dispatchReducer = (rows: readonly Row[], reducer: Record<string, unknown>): unknown =>
  acpRuntime.dispatch("runtime:history", {
    profile,
    session: SESSION,
    context: { cwd: CWD, reducer },
    transcript: rows.length === 0 ? "" : body(rows),
  });
const runBoundedChunk = (rows: readonly Row[], idx: LocalIndex): ReduceOut => {
  const keys = dispatchReducer(rows, { phase: "keys", line: idx.line });
  if (!isKeysOut(keys)) throw new Error("expected keys output");
  const seen = keys.replayKeys.filter((k) => idx.seen.has(k));
  const aliases: Record<string, string> = {};
  for (const k of keys.aliasKeys) {
    const v = idx.aliases.get(k);
    if (v !== undefined) aliases[k] = v;
  }
  const itemsLookup: Record<
    string,
    { readonly order: number; readonly hash: string; readonly owner: string }
  > = {};
  if (keys.hasVisible) {
    const itemRes = dispatchReducer(rows, {
      phase: "items",
      line: idx.line,
      seen,
      aliases,
    });
    if (!isItemsOut(itemRes)) throw new Error("expected items output");
    for (const k of itemRes.itemKeys) {
      const m = idx.items.get(k);
      if (m !== undefined) itemsLookup[k] = m;
    }
  }
  const out = dispatchReducer(rows, {
    phase: "reduce",
    line: idx.line,
    nextOrder: idx.nextOrder,
    seen,
    aliases,
    items: itemsLookup,
  });
  if (!isReduceOut(out)) throw new Error("expected reduce output");
  idx.line = out.line;
  idx.nextOrder = out.nextOrder;
  for (const k of out.seenDelta) idx.seen.add(k);
  for (const [k, v] of Object.entries(out.aliasDelta)) idx.aliases.set(k, v);
  for (const [k, v] of Object.entries(out.itemDelta)) idx.items.set(k, v);
  return out;
};

describe("acpRuntime claude-project history", () => {
  it("deduplicates replay across key pages and commits aliases only for the admitted prefix", () => {
    const a = said("a", "m1", text("one"));
    const b = said("b", "m2", text("two"));
    const rows = [a, a, b, a];
    const direct = dispatchReducer(rows, { phase: "keys", line: 0 });
    if (!isKeysOut(direct)) throw new Error("expected direct keys");
    expect(direct.replayKeys).toHaveLength(2);
    const [first, second] = direct.replayKeys;
    const stage = { stageId: "paged-duplicates", line: 0 };
    const args = { ...stage, aliases: {}, seen: [], maxChanges: 1 };
    try {
      const start = dispatchReducer(rows, {
        ...stage,
        phase: "stage",
        reset: true,
        final: true,
        maxBytes: 228,
      });
      expect(start).toMatchObject({ keys: { replayKeys: [first], done: false } });
      expect(dispatchReducer([], { ...stage, phase: "keys" })).toMatchObject({
        replayKeys: [second],
        done: true,
      });
      expect(dispatchReducer([], { ...args, phase: "items" })).toMatchObject({ admittedLines: 2 });
      const result = dispatchReducer([], { ...args, phase: "reduce", items: {}, nextOrder: 0 });
      if (!isReduceOut(result)) throw new Error("expected reduction");
      expect(result).toMatchObject({ line: 2, nextOrder: 1, seenDelta: [first], changeCount: 1 });
      expect(result.aliasDelta).toEqual({ "u:a": "m:m1", "m:m1": "m:m1", "um:a": "m1" });
    } finally {
      dispatchReducer([], { phase: "drop", stageIds: [stage.stageId], line: 0 });
    }
  });

  it("keeps both sides of a turn as visible text with native keys in append order", () => {
    const rows = [
      user("u-1", "fix the build"),
      said("a-1", "msg-1", { type: "thinking", thinking: "secret plan" }, { apiBlockIndex: 0 }),
      said("a-2", "msg-1", text("Looking now."), { apiBlockIndex: 1 }),
      said(
        "a-3",
        "msg-1",
        { type: "tool_use", id: "t-1", name: "Bash", input: {} },
        { apiBlockIndex: 2 },
      ),
      user("u-2", [{ type: "tool_result", tool_use_id: "t-1", content: "ok" }], {
        toolUseResult: {},
      }),
      said("a-4", "msg-2", text("Fixed."), { apiBlockIndex: 0 }),
    ];
    expect(view(history(rows))).toEqual([
      ["user:u:u-1:0", 0, 0, "user", "fix the build"],
      ["assistant:m:msg-1:1", 1, 2, "assistant", "Looking now."],
      ["assistant:m:msg-2:0", 2, 5, "assistant", "Fixed."],
    ]);
    expect(Object.isFrozen(history(rows))).toBe(true);
    expect(history([])).toEqual([]);
  });

  it("excludes sidechains, meta, synthetic, attachments, environment and other records", () => {
    const rows = [
      user("u-1", "hello"),
      user("u-2", "injected context", { isMeta: true }),
      user("u-3", "summary", { isCompactSummary: true }),
      said("a-1", "msg-s", text("from a subagent"), { isSidechain: true }),
      {
        ...said("a-2", "msg-syn", text("No response requested.")),
        message: { id: "msg-syn", role: "assistant", model: "<synthetic>", content: [text("x")] },
      },
      { ...base, type: "attachment", uuid: "x-1", attachment: { text: "env" } },
      { ...base, type: "system", uuid: "x-2", content: "system note" },
      { type: "last-prompt", lastPrompt: "hello" },
      user("u-4", [text("a"), { type: "image", source: {} }, text("b")]),
    ];
    expect(view(history(rows))).toEqual([
      ["user:u:u-1:0", 0, 0, "user", "hello"],
      ["user:u:u-4:0", 1, 8, "user", "a"],
      ["user:u:u-4:2", 2, 8, "user", "b"],
    ]);
  });

  it("keeps equal text under distinct ids and suppresses byte replays", () => {
    const one = said("a-1", "msg-1", text("Done."), { apiBlockIndex: 0 });
    const rows = [
      user("u-1", "ok"),
      one,
      user("u-2", "ok"),
      said("a-2", "msg-2", text("Done.")),
      one,
    ];
    expect(view(history(rows))).toEqual([
      ["user:u:u-1:0", 0, 0, "user", "ok"],
      ["assistant:m:msg-1:0", 1, 1, "assistant", "Done."],
      ["user:u:u-2:0", 2, 2, "user", "ok"],
      ["assistant:m:msg-2:0", 3, 3, "assistant", "Done."],
    ]);
  });

  it("revises a key in place on an edit and ignores a later replay of the older bytes", () => {
    const first = said("a-1", "msg-1", text("Draft"), { apiBlockIndex: 0 });
    const edit = said("a-2", "msg-1", text("Draft, finished"), { apiBlockIndex: 0 });
    const same = said("a-3", "msg-1", text("Draft, finished"), { apiBlockIndex: 0 });
    expect(view(history([user("u-1", "go"), first, edit, same, first]))).toEqual([
      ["user:u:u-1:0", 0, 0, "user", "go"],
      ["assistant:m:msg-1:0", 1, 2, "assistant", "Draft, finished"],
    ]);
  });

  it("freezes first-visible UUID anchor across a later hidden association and message-only follow-up", () => {
    const bare = {
      ...said("a-1", "", text("Hi")),
      message: { role: "assistant", content: [text("Hi")] },
    };
    const namedHidden = said("a-1", "msg-1", { type: "thinking", thinking: "" });
    const msgOnlyFollowUp = {
      ...base,
      type: "assistant",
      apiBlockIndex: 0,
      message: { id: "msg-1", role: "assistant", model: "model-a", content: [text("Hi again")] },
    };
    expect(view(history([bare, namedHidden]))).toEqual([
      ["assistant:u:a-1:0", 0, 0, "assistant", "Hi"],
    ]);
    expect(view(history([bare, namedHidden, msgOnlyFollowUp]))).toEqual([
      ["assistant:u:a-1:0", 0, 2, "assistant", "Hi again"],
    ]);

    const bareA = {
      ...said("a-2", "", text("A")),
      message: { role: "assistant", content: [text("A")] },
    };
    const namedB = said("a-2", "msg-2", text("B"));
    const idx = emptyIndex();
    const out1 = runBoundedChunk([bareA], idx);
    const out2 = runBoundedChunk([namedB], idx);
    expect(view([...out1.changes, ...out2.changes])).toEqual([
      ["assistant:u:a-2:0", 0, 0, "assistant", "A"],
      ["assistant:u:a-2:0", 0, 1, "assistant", "B"],
    ]);
    expect(view(history([bareA, namedB]))).toEqual([["assistant:u:a-2:0", 0, 1, "assistant", "B"]]);
  });

  it("ignores a hidden UUID alone and stays identical across every chunk split", () => {
    const hiddenBare = {
      ...base,
      type: "assistant",
      uuid: "a-1",
      message: { role: "assistant", content: [{ type: "thinking", thinking: "hidden" }] },
    };
    const marker = user("u-marker", "marker");
    const visibleNamed = said("a-1", "msg-1", text("Hi"), { apiBlockIndex: 1 });
    const stop = user("u-stop", "stop");
    const rows = [hiddenBare, marker, visibleNamed, stop];

    const expected = [
      ["user:u:u-marker:0", 0, 1, "user", "marker"],
      ["assistant:m:msg-1:1", 1, 2, "assistant", "Hi"],
      ["user:u:u-stop:0", 2, 3, "user", "stop"],
    ];
    expect(view(history(rows))).toEqual(expected);
    for (let split = 1; split < rows.length; split += 1) {
      const idx = emptyIndex();
      const first = runBoundedChunk(rows.slice(0, split), idx);
      const second = runBoundedChunk(rows.slice(split), idx);
      expect(view([...first.changes, ...second.changes])).toEqual(expected);
    }
  });

  it("refuses merging two emitted anchors and contradictory uuid-message mappings", () => {
    const bare1 = {
      ...said("a-1", "", text("one")),
      message: { role: "assistant", content: [text("one")] },
    };
    const bare2 = {
      ...said("a-2", "", text("two")),
      message: { role: "assistant", content: [text("two")] },
    };
    refused([
      bare1,
      bare2,
      said("a-1", "msg-1", { type: "thinking", thinking: "" }),
      said("a-2", "msg-1", { type: "thinking", thinking: "" }),
    ]);
    refused([
      bare1,
      said("a-1", "msg-1", { type: "thinking", thinking: "" }),
      said("a-1", "msg-2", text("conflict")),
    ]);
  });

  it("refuses another session or cwd, contradictory roles, missing identity and ambiguous blocks", () => {
    refused([user("u-1", "hi", { sessionId: "sess-2" })]);
    refused([user("u-1", "hi", { cwd: "/work/other" })]);
    refused([{ ...user("u-1", "hi"), message: { role: "assistant", content: "hi" } }]);
    refused([{ ...user("u-1", "hi"), uuid: undefined }]);
    refused([user("u-1", { text: "hi" })]);
    refused([user("u-1", [{ type: "text", text: 7 }])]);
    refused([user("u-1", "hi", { apiBlockIndex: -1 })]);
    refused([said("a-1", "msg-1", text("one")), said("a-2", "msg-1", text("two"))]);
    refused([said("a-1", "msg-1", text("x")), { ...said("a-1", "msg-2", text("y")) }]);
    refused(['{"type":"user"', user("u-1", "hi")]);
    refused([user("u-1", "hi"), ""]);
  });

  it("refuses a bad context through the runtime contract", () => {
    expect(() => history([user("u-1", "hi")], { context: { cwd: "rel" } })).toThrow(
      /runtime:history context is invalid/,
    );
  });

  it("reduces ordered multi-block revisions identically across batched and chunked schedules", () => {
    const seed = [said("a-0", "msg-1", text("A0"), { apiBlockIndex: 0 })];
    const twoBlock = {
      ...base,
      type: "assistant",
      uuid: "a-1",
      apiBlockIndex: 0,
      message: {
        id: "msg-1",
        role: "assistant",
        model: "model-a",
        content: [text("A1"), text("B")],
      },
    };
    const revA2 = said("a-2", "msg-1", text("A2"), { apiBlockIndex: 0 });
    const stop = user("u-stop", "stop");

    const idxBatched = emptyIndex();
    runBoundedChunk(seed, idxBatched);
    const batched = runBoundedChunk([twoBlock, revA2, stop], idxBatched);

    const idxSep = emptyIndex();
    runBoundedChunk(seed, idxSep);
    const separate: unknown[] = [];
    for (const row of [twoBlock, revA2, stop]) {
      separate.push(...runBoundedChunk([row], idxSep).changes);
    }

    const expected = [
      ["assistant:m:msg-1:0", 0, 1, "assistant", "A1"],
      ["assistant:m:msg-1:1", 1, 1, "assistant", "B"],
      ["assistant:m:msg-1:0", 0, 2, "assistant", "A2"],
      ["user:u:u-stop:0", 2, 3, "user", "stop"],
    ];
    expect(view(batched.changes)).toEqual(expected);
    expect(view(separate)).toEqual(expected);

    const hidden = Array.from({ length: 200 }, (_, i) =>
      said(`h-${i}`, `msg-h-${i}`, { type: "thinking", thinking: `secret-${i}` }),
    );
    const seenBefore = idxBatched.seen.size;
    const afterHidden = runBoundedChunk(hidden, idxBatched);
    expect(afterHidden.changes).toEqual([]);
    expect(afterHidden.seenDelta).toEqual([]);
    expect(idxBatched.seen.size).toBe(seenBefore);
  });

  it("stages fragments, hashes incrementally, and pulls bounded text chunks identically", () => {
    const replay = said("a-1", "msg-1", text('Hello\t"world"\n🚀😀 end'), { apiBlockIndex: 0 });
    const rows = [
      user("u-1", "line-one\twith\ttabs 🚀"),
      replay,
      said("a-2", "msg-1", text("Updated 🚀".repeat(120)), { apiBlockIndex: 0 }),
      replay,
    ];
    const raw = rows.map((r) => JSON.stringify(r)).join("\r\n") + "\r\n";
    const stageId = "st-1";
    let stageOut: unknown;
    let stageHashed = 0;
    const step = 37;
    for (let pos = 0; pos < raw.length; pos += step) {
      const end = Math.min(pos + step, raw.length);
      stageOut = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "stage",
            stageId,
            line: 0,
            reset: pos === 0,
            final: end === raw.length,
          },
        },
        transcript: raw.slice(pos, end),
      });
      if (!isObj(stageOut)) throw new Error("expected stage output");
      expect(stageOut["phase"]).toBe("stage");
      stageHashed += Number(stageOut["hashedBytes"] ?? 0);
    }
    expect(stageHashed).toBeGreaterThan(0);
    if (
      !isObj(stageOut) ||
      !isObj(stageOut["keys"]) ||
      typeof stageOut["keys"]["lines"] !== "number" ||
      stageOut["keys"]["hasVisible"] !== true
    ) {
      throw new Error("expected stage keys");
    }
    const itemsRes = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: { phase: "items", stageId, line: 0, seen: [], aliases: {} },
      },
      transcript: "",
    });
    if (!isItemsOut(itemsRes)) throw new Error("expected items output");
    const strPool: string[] = [];
    if (Array.isArray(itemsRes.itemPool)) {
      for (const s of itemsRes.itemPool) strPool.push(String(s));
    }
    let reduceOut: unknown;
    let reduceSteps = 0;
    let reduceHashed = 0;
    while (true) {
      reduceSteps += 1;
      reduceOut = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "reduce",
            stageId,
            line: 0,
            nextOrder: 0,
            seen: [],
            aliases: {},
            items: {},
            hashCap: 64,
          },
        },
        transcript: "",
      });
      if (!isObj(reduceOut)) throw new Error("expected reduce output");
      if (Array.isArray(reduceOut["deltaPool"])) {
        for (const s of reduceOut["deltaPool"]) strPool.push(String(s));
      }
      reduceHashed += Number(reduceOut["hashedBytes"] ?? 0);
      if (reduceOut["done"] !== false) break;
    }
    expect(reduceSteps).toBeGreaterThan(2);
    expect(reduceHashed).toBeGreaterThan(0);
    if (!isReduceOut(reduceOut)) throw new Error("expected final reduce output");
    expect(reduceOut.changes).toEqual([]);
    const rebuilt = new Map<
      number,
      { id: string; order: number; revision: number; role: string; text: string }
    >();
    let pullSteps = 0;
    while (true) {
      pullSteps += 1;
      const pullOut = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: { phase: "pull", stageId, line: 0, maxBytes: 512 },
        },
        transcript: "",
      });
      expect(Buffer.byteLength(JSON.stringify(pullOut))).toBeLessThanOrEqual(512);
      if (!isObj(pullOut) || pullOut["phase"] !== "pull" || !Array.isArray(pullOut["chunks"])) {
        throw new Error("expected pull output");
      }
      for (const ch of pullOut["chunks"]) {
        if (!isObj(ch)) throw new Error("bad chunk");
        const index = Number(ch["index"]);
        const prev = rebuilt.get(index);
        const textPart = String(ch["text"]);
        const rawId = typeof ch["id"] === "string" ? ch["id"] : "";
        const prefix = typeof ch["anchorPrefix"] === "string" ? ch["anchorPrefix"] : "";
        const anchorBody = strPool[Number(ch["anchorIdx"])] ?? "";
        const anchor = prefix ? `${prefix}:${anchorBody}` : anchorBody;
        const id = rawId || `${String(ch["role"])}:${anchor}:${Number(ch["slot"])}`;
        if (prev) {
          prev.text += textPart;
        } else {
          rebuilt.set(index, {
            id,
            order: Number(ch["order"]),
            revision: Number(ch["revision"]),
            role: String(ch["role"]),
            text: textPart,
          });
        }
      }
      if (pullOut["done"] === true) break;
    }
    expect(pullSteps).toBeGreaterThan(3);
    const snapshot = new Map<string, unknown>();
    for (const [, item] of [...rebuilt.entries()].toSorted((a, b) => a[0] - b[0])) {
      snapshot.set(item.id, item);
    }
    expect(view([...snapshot.values()])).toEqual(view(history(rows)));
  });

  it.each([
    [2, 1_043_191, 160_000, false],
    [500, 1_048_546, 65_536, true],
    [500, 1_048_576, 200_000, false],
  ] as const)(
    "stages %i blocks in %i bytes with a pooled multibyte identity",
    (count, bytes, size, separate) => {
      const uuid = "字".repeat(1_000);
      const stageId = "edge-" + bytes;
      const content = Array.from({ length: count }, (_, i) => ({
        type: "text",
        text: "a" + i + "-",
      }));
      const encode = () =>
        JSON.stringify({
          type: "user",
          sessionId: SESSION,
          cwd: CWD,
          uuid,
          message: { role: "user", content },
        }) + "\n";
      const pad = bytes - Buffer.byteLength(encode());
      const perBlock = Math.floor(pad / count);
      for (const [i, block] of content.entries()) {
        block.text += "x".repeat(perBlock + (i === 0 ? pad % count : 0));
      }
      const row = encode();
      expect(Buffer.byteLength(row)).toBe(bytes);
      const parts = [];
      for (let pos = 0; pos < row.length; pos += size) parts.push(row.slice(pos, pos + size));
      if (separate) parts.push("");
      for (const [i, transcript] of parts.entries()) {
        const final = i === parts.length - 1;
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
              final,
              maxBytes: 200_000,
              hashCap: 210_000,
            },
          },
        });
        expect(out).toMatchObject({ phase: "stage", accepted: true });
        if (final)
          expect(out).toMatchObject({
            keys: { lines: 1, done: true, aliasKeys: ["u:" + uuid, "um:" + uuid] },
          });
      }
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        transcript: "",
        context: { cwd: CWD, reducer: { phase: "drop", stageIds: [stageId], line: 0 } },
      });
    },
  );

  it("paginates 500-block row across items, reduce, and pull within exact UTF-8 maxBytes", () => {
    const blocks = Array.from({ length: 500 }, (_, i) => ({ type: "text", text: `blk-${i}` }));
    const row = `${JSON.stringify({
      type: "user",
      sessionId: SESSION,
      cwd: CWD,
      uuid: "u-500-blocks-row",
      message: { role: "user", content: blocks },
    })}\n`;
    const stageId = "s-500-blocks";
    const maxBytes = 4096;
    const stOut = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: { phase: "stage", stageId, line: 0, reset: true, final: true, maxBytes },
      },
      transcript: row,
    });
    expect(Buffer.byteLength(JSON.stringify(stOut), "utf8")).toBeLessThanOrEqual(maxBytes);

    const pool: string[] = [];
    const itemRefs: unknown[] = [];
    let itemPages = 0;
    while (true) {
      itemPages += 1;
      const out = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: { phase: "items", stageId, line: 0, seen: [], aliases: {}, maxBytes },
        },
        transcript: "",
      });
      expect(Buffer.byteLength(JSON.stringify(out), "utf8")).toBeLessThanOrEqual(maxBytes);
      if (!isObj(out) || !Array.isArray(out["itemRefs"])) throw new Error("bad items page");
      if (Array.isArray(out["itemPool"])) {
        for (const s of out["itemPool"]) pool.push(String(s));
      }
      for (const r of out["itemRefs"]) itemRefs.push(r);
      if (out["done"] === true) break;
    }
    expect(itemPages).toBeGreaterThanOrEqual(1);
    expect(pool.length).toBeGreaterThanOrEqual(1);
    expect(itemRefs.length).toBe(500);

    const itemDeltaCompact: unknown[] = [];
    let reducePages = 0;
    while (true) {
      reducePages += 1;
      const out = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "reduce",
            stageId,
            line: 0,
            nextOrder: 0,
            seen: [],
            aliases: {},
            items: {},
            hashCap: 100_000,
            maxBytes,
          },
        },
        transcript: "",
      });
      expect(Buffer.byteLength(JSON.stringify(out), "utf8")).toBeLessThanOrEqual(maxBytes);
      if (!isObj(out)) throw new Error("bad reduce page");
      if (Array.isArray(out["itemDeltaCompact"])) {
        for (const t of out["itemDeltaCompact"]) itemDeltaCompact.push(t);
      }
      if (out["done"] === true) break;
    }
    expect(reducePages).toBeGreaterThanOrEqual(2);
    expect(itemDeltaCompact.length).toBe(500);

    let pulled = 0;
    let pullPages = 0;
    while (true) {
      pullPages += 1;
      const out = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: { cwd: CWD, reducer: { phase: "pull", stageId, line: 0, maxBytes } },
        transcript: "",
      });
      expect(Buffer.byteLength(JSON.stringify(out), "utf8")).toBeLessThanOrEqual(maxBytes);
      if (!isObj(out) || !Array.isArray(out["chunks"])) throw new Error("bad pull page");
      pulled += out["chunks"].length;
      if (out["done"] === true) break;
    }
    expect(pullPages).toBeGreaterThan(5);
    expect(pulled).toBe(500);
  });

  it("pull respects exact UTF-8 byte length on multibyte ids and never exceeds maxBytes", () => {
    const longId = "é".repeat(500) + "中".repeat(500);
    const row = `${JSON.stringify({
      type: "user",
      sessionId: SESSION,
      cwd: CWD,
      uuid: longId,
      message: { role: "user", content: "hello multibyte id" },
    })}\n`;
    const stageId = "s-mb-id";
    acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: { phase: "stage", stageId, line: 0, reset: true, final: true, maxBytes: 8192 },
      },
      transcript: row,
    });
    const red = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: {
          phase: "reduce",
          stageId,
          line: 0,
          nextOrder: 0,
          seen: [],
          aliases: {},
          items: {},
          hashCap: 65_536,
          maxBytes: 8192,
        },
      },
      transcript: "",
    });
    expect(Buffer.byteLength(JSON.stringify(red), "utf8")).toBeLessThanOrEqual(8192);
    if (!isObj(red) || !Array.isArray(red["changes"])) throw new Error("expected reduce");
    expect(red["changes"].length).toBe(1);

    const stageId2 = "s-mb-id-pull";
    acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: { phase: "stage", stageId: stageId2, line: 0, reset: true, final: true },
      },
      transcript: row,
    });
    acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: {
          phase: "reduce",
          stageId: stageId2,
          line: 0,
          nextOrder: 0,
          seen: [],
          aliases: {},
          items: {},
          hashCap: 65_536,
        },
      },
      transcript: "",
    });
    for (const tiny of [96, 160]) {
      const p = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: { phase: "pull", stageId: stageId2, line: 0, maxBytes: tiny },
        },
        transcript: "",
      });
      expect(Buffer.byteLength(JSON.stringify(p), "utf8")).toBeLessThanOrEqual(tiny);
      if (!isObj(p)) throw new Error("expected pull");
      expect(p["done"]).toBe(false);
      expect(p["chunks"]).toEqual([]);
    }
    const okPull = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: { cwd: CWD, reducer: { phase: "pull", stageId: stageId2, line: 0, maxBytes: 1024 } },
      transcript: "",
    });
    expect(Buffer.byteLength(JSON.stringify(okPull), "utf8")).toBeLessThanOrEqual(1024);
    if (!isObj(okPull) || !Array.isArray(okPull["chunks"])) throw new Error("expected pull");
    expect(okPull["done"]).toBe(true);
    expect(okPull["chunks"].length).toBe(1);
  });

  it("hashes multibyte content by UTF-8 byte count and never evicts active stages", () => {
    const mbBody = "中".repeat(10_000);
    const row = `${JSON.stringify({
      type: "user",
      sessionId: SESSION,
      cwd: CWD,
      uuid: "u-mb-hash",
      message: { role: "user", content: mbBody },
    })}\n`;
    const stageId = "s-mb-hash";
    const stOut = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: { phase: "stage", stageId, line: 0, reset: true, final: true, maxBytes: 65_536 },
      },
      transcript: row,
    });
    if (!isObj(stOut)) throw new Error("expected stage");
    expect(stOut["hashedBytes"]).toBe(Buffer.byteLength(row.slice(0, -1), "utf8"));

    let totalBodyHashed = 0;
    let steps = 0;
    while (true) {
      steps += 1;
      const out = acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "reduce",
            stageId,
            line: 0,
            nextOrder: 0,
            seen: [],
            aliases: {},
            items: {},
            hashCap: 12_000,
            maxBytes: 65_536,
          },
        },
        transcript: "",
      });
      if (!isObj(out)) throw new Error("expected reduce");
      const hb = Number(out["hashedBytes"] ?? 0);
      expect(hb).toBeLessThanOrEqual(12_000);
      totalBodyHashed += hb;
      if (out["done"] === true) break;
    }
    expect(steps).toBeGreaterThanOrEqual(3);
    expect(totalBodyHashed).toBe(30_000);

    const ids: string[] = [];
    for (let i = 0; i < 64; i += 1) {
      const id = `s-cap-${i}`;
      ids.push(id);
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: { phase: "stage", stageId: id, line: 0, reset: true, final: false },
        },
        transcript: "{",
      });
    }
    expect(() =>
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "stage",
            stageId: "s-cap-overflow",
            line: 0,
            reset: true,
            final: false,
          },
        },
        transcript: "{",
      }),
    ).toThrow();
    const keep = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: {
        cwd: CWD,
        reducer: { phase: "stage", stageId: "s-cap-0", line: 0, reset: false, final: false },
      },
      transcript: "}",
    });
    expect(isObj(keep) && keep["accepted"] === true).toBe(true);
    const dropped = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: { cwd: CWD, reducer: { phase: "drop", stageIds: ids, line: 0 } },
      transcript: "",
    });
    expect(dropped).toEqual({ phase: "drop", dropped: 64, confirmed: ids });
  });

  it("rejects lone surrogates, honors hashCap, and interns 500-block valid ids", () => {
    const loneLine = `{"sessionId":"${SESSION}","cwd":"${CWD}","timestamp":"2026-12-14T10:00:00.000Z","type":"user","uuid":"\\ud800","message":{"role":"user","content":[{"type":"text","text":"a"}]}}\n`;
    expect(() =>
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "stage",
            stageId: "s-lone",
            line: 0,
            reset: true,
            final: true,
            hashCap: 4096,
            maxBytes: 4096,
          },
        },
        transcript: loneLine,
      }),
    ).toThrow();

    const cappedLine = `${JSON.stringify({
      sessionId: SESSION,
      cwd: CWD,
      timestamp: "2026-12-14T10:00:00.000Z",
      type: "user",
      uuid: "u-cap",
      message: { role: "user", content: [{ type: "text", text: "x".repeat(500) }] },
    })}\n`;
    expect(() =>
      acpRuntime.dispatch("runtime:history", {
        profile,
        session: SESSION,
        context: {
          cwd: CWD,
          reducer: {
            phase: "stage",
            stageId: "s-hcap",
            line: 0,
            reset: true,
            final: true,
            hashCap: 16,
            maxBytes: 4096,
          },
        },
        transcript: cappedLine,
      }),
    ).toThrow();

    const dropAlreadyAbsent = acpRuntime.dispatch("runtime:history", {
      profile,
      session: SESSION,
      context: { cwd: CWD, reducer: { phase: "drop", stageIds: ["s-lone", "s-hcap"], line: 0 } },
      transcript: "",
    });
    expect(dropAlreadyAbsent).toEqual({
      phase: "drop",
      dropped: 0,
      confirmed: ["s-lone", "s-hcap"],
    });
  });
});
