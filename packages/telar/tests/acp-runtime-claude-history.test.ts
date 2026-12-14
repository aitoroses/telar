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

interface StreamOut {
  readonly items: readonly unknown[];
  readonly changes: readonly unknown[];
  readonly state: { readonly seen: readonly string[] };
}
const isStreamOut = (v: unknown): v is StreamOut => {
  if (typeof v !== "object" || v === null) return false;
  const r = new Map<string, unknown>(Object.entries(v));
  const st = r.get("state");
  const seen =
    typeof st === "object" && st !== null
      ? new Map<string, unknown>(Object.entries(st)).get("seen")
      : undefined;
  return Array.isArray(r.get("items")) && Array.isArray(r.get("changes")) && Array.isArray(seen);
};
const streamHistory = (rows: readonly Row[], state: unknown): StreamOut => {
  const out: unknown = acpRuntime.dispatch("runtime:history", {
    profile,
    session: SESSION,
    context: { cwd: CWD, stream: true, state },
    transcript: rows.length === 0 ? "" : body(rows),
  });
  if (!isStreamOut(out)) throw new Error("expected stream output");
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

  it("resolves a UUID-only block to the message id that names it later", () => {
    const bare = {
      ...said("a-1", "", text("Hi")),
      message: { role: "assistant", content: [text("Hi")] },
    };
    const named = said("a-1", "msg-1", { type: "thinking", thinking: "" });
    expect(view(history([bare, named]))).toEqual([
      ["assistant:m:msg-1:0", 0, 0, "assistant", "Hi"],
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

  it("streams ordered multi-block revisions identically across batched and chunked schedules", () => {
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

    const init = streamHistory(seed, null);
    const batched = streamHistory([twoBlock, revA2, stop], init.state);

    let st: unknown = init.state;
    const separate: unknown[] = [];
    for (const row of [twoBlock, revA2, stop]) {
      const step = streamHistory([row], st);
      separate.push(...step.changes);
      st = step.state;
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
    const afterHidden = streamHistory(hidden, batched.state);
    expect(afterHidden.changes).toEqual([]);
    expect(afterHidden.state.seen.length).toBe(batched.state.seen.length);
  });
});
