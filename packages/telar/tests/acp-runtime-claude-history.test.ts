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
});
