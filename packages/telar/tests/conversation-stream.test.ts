import { describe, expect, it } from "vitest";
import {
  type ConversationBinding,
  type ConversationDirection,
  decodeConversationFrame,
} from "../src/conversation.js";
import { createConversationFrameValidator } from "../src/conversation-stream.js";

const BINDING: ConversationBinding = {
  instance: "acme",
  surface: "acme/surface/chat/1",
  seat: "s-000001",
  generation: "gen-1",
};

const codeOf = (
  line: string,
  direction: ConversationDirection,
  binding: ConversationBinding = BINDING,
): number => {
  const r = decodeConversationFrame(line, { binding, direction });
  if (r.ok) return 0;
  switch (r.code) {
    case "UNSUPPORTED_VERSION":
      return 2;
    case "WRONG_DIRECTION":
      return 3;
    case "STALE_BINDING":
      return 4;
    default:
      return 1;
  }
};

const streamCode = (
  line: string,
  direction: ConversationDirection,
  chunkSize: number,
  binding: ConversationBinding = BINDING,
): number => {
  const v = createConversationFrameValidator({ binding, direction });
  for (let i = 0; i < line.length; i += chunkSize) {
    if (!v.feed(line.slice(i, i + chunkSize))) return 1;
  }
  return v.finish();
};

const base = (kind: string, extra: Record<string, unknown>) =>
  JSON.stringify({ format: "telar.conversation/1", kind, ...BINDING, ...extra });

describe("createConversationFrameValidator parity with decodeConversationFrame", () => {
  const cases: readonly (readonly [string, ConversationDirection, string])[] = [
    ["register minimal", "client-to-host", base("register", { requestId: "r1" })],
    [
      "register cursor",
      "client-to-host",
      base("register", { requestId: "r1", cursor: { epoch: "e".repeat(5000), offset: 0 } }),
    ],
    [
      "ack escaped",
      "client-to-host",
      `{"format":"telar.conversation/1","kind":"ack","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"gen-1","requestId":"${"\\u0072".repeat(100)}","cursor":{   "epoch":"ep-1" , "offset" : 42 }}`,
    ],
    ["submit", "client-to-host", base("submit", { requestId: "r1", text: "hi" })],
    ["interrupt", "client-to-host", base("interrupt", { requestId: "r1", attemptId: "a1" })],
    ["request-status", "client-to-host", base("request-status", { requestId: "r1" })],
    ["reply", "client-to-host", base("reply", { requestId: "r1", askId: "q1", text: "yes" })],
    [
      "client error",
      "client-to-host",
      base("error", { code: "CAPABILITY_UNAVAILABLE", requestId: "r1" }),
    ],
    ["client error missing req", "client-to-host", base("error", { code: "REFUSED" })],
    ["host error no req", "host-to-client", base("error", { code: "INVALID_FRAME" })],
    ["host error with req", "host-to-client", base("error", { code: "CONFLICT", requestId: "r1" })],
    ["focus", "host-to-client", base("focus", { requestId: "f1" })],
    [
      "snapshot",
      "host-to-client",
      base("snapshot", {
        requestId: "r1",
        cursor: { epoch: "e1", offset: 2 },
        complete: true,
        items: [
          { id: "u:1", order: 0, revision: 0, role: "user", text: "a" },
          { id: "a:2", order: 1, revision: 0, role: "assistant", text: "b😀" },
        ],
      }),
    ],
    [
      "snapshot dup item id",
      "host-to-client",
      base("snapshot", {
        requestId: "r1",
        cursor: { epoch: "e1", offset: 2 },
        complete: true,
        items: [
          { id: "u:1", order: 0, revision: 0, role: "user", text: "a" },
          { id: "u:1", order: 1, revision: 0, role: "assistant", text: "b" },
        ],
      }),
    ],
    [
      "snapshot bad order",
      "host-to-client",
      base("snapshot", {
        requestId: "r1",
        cursor: { epoch: "e1", offset: 2 },
        complete: true,
        items: [
          { id: "u:1", order: 2, revision: 0, role: "user", text: "a" },
          { id: "a:2", order: 2, revision: 0, role: "assistant", text: "b" },
        ],
      }),
    ],
    [
      "upsert",
      "host-to-client",
      base("upsert", {
        cursor: { epoch: "e1", offset: 3 },
        item: { id: "u:1", order: 0, revision: 1, role: "user", text: "" },
      }),
    ],
    ["activity idle", "host-to-client", base("activity", { state: "idle" })],
    ["activity running", "host-to-client", base("activity", { state: "running", attemptId: "a1" })],
    ["activity running no id", "host-to-client", base("activity", { state: "running" })],
    ["status pending", "host-to-client", base("status", { requestId: "r1", state: "pending" })],
    [
      "status settled",
      "host-to-client",
      base("status", { requestId: "r1", state: "settled", workId: "w1" }),
    ],
    ["inbox", "host-to-client", base("inbox", { questions: [{ id: "q1", question: "why?" }] })],
    [
      "unsupported version",
      "client-to-host",
      JSON.stringify({
        format: "telar.conversation/2",
        kind: "register",
        ...BINDING,
        requestId: "r1",
      }),
    ],
    ["wrong direction", "client-to-host", base("focus", { requestId: "r1" })],
    [
      "stale binding",
      "client-to-host",
      JSON.stringify({
        format: "telar.conversation/1",
        kind: "register",
        ...BINDING,
        seat: "other",
        requestId: "r1",
      }),
    ],
    [
      "duplicate key",
      "client-to-host",
      '{"format":"telar.conversation/1","kind":"register","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"gen-1","requestId":"r1","requestId":"r2"}',
    ],
    [
      "trailing comma",
      "client-to-host",
      '{"format":"telar.conversation/1","kind":"register","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"gen-1","requestId":"r1",}',
    ],
    [
      "negative offset",
      "client-to-host",
      '{"format":"telar.conversation/1","kind":"ack","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"gen-1","requestId":"r1","cursor":{"epoch":"e","offset":-1}}',
    ],
    [
      "float offset",
      "client-to-host",
      '{"format":"telar.conversation/1","kind":"ack","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"gen-1","requestId":"r1","cursor":{"epoch":"e","offset":1.0}}',
    ],
    [
      "lone surrogate escape in req",
      "client-to-host",
      '{"format":"telar.conversation/1","kind":"register","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"gen-1","requestId":"\\ud800"}',
    ],
    ["surrogate pair across chunks", "client-to-host", base("register", { requestId: "a😀b" })],
    ["whitespace only req", "client-to-host", base("register", { requestId: "  \t " })],
    ["embedded newline", "client-to-host", `${base("register", { requestId: "r1" })}\n`],
  ];

  it("matches decodeConversationFrame across chunk sizes 1, 7, and full", () => {
    for (const [label, dir, line] of cases) {
      const want = codeOf(line, dir);
      for (const size of [1, 7, line.length + 1]) {
        expect(streamCode(line, dir, size), `${label} chunk=${size}`).toBe(want);
      }
    }
  });
});
