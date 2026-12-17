import { describe, expect, it } from "vitest";
import {
  CONVERSATION_FORMAT,
  createConversationFrameStream,
  decodeConversationFrame,
  type ConversationBinding,
  type ConversationDirection,
} from "../src/conversation.js";

const binding: ConversationBinding = {
  instance: "acme",
  surface: "acme/surface/chat/1",
  seat: "s-000001",
  generation: "g-1",
};
const head = { format: CONVERSATION_FORMAT, ...binding };
const cursor = { epoch: "e-1", offset: 3 };
const decode = (frame: unknown, direction: ConversationDirection = "host-to-client") =>
  decodeConversationFrame(typeof frame === "string" ? frame : JSON.stringify(frame), {
    binding,
    direction,
  });

describe("telar.conversation/1 frame stream", () => {
  it("matches decodeConversationFrame when streamed across escape, surrogate, and prefix-shrinking boundaries", () => {
    const pushAll = (
      line: string,
      direction: "client-to-host" | "host-to-client",
      chunkSize: number,
      expectedEpoch?: string,
    ) => {
      const stream = createConversationFrameStream(
        { binding, direction },
        {
          emitRequestId: direction === "client-to-host",
          ...(expectedEpoch !== undefined ? { expectedEpoch } : {}),
        },
      );
      let reqId = "";
      let last: ReturnType<typeof stream.push> = { state: "pending", reqChunk: "" };
      for (let i = 0; i < line.length || i === 0; i += chunkSize) {
        const end = Math.min(line.length, i + chunkSize);
        const isFinal = end === line.length;
        last = stream.push(line.slice(i, end), isFinal);
        if (last.state !== "err") reqId += last.reqChunk;
        if (last.state === "err" || isFinal) break;
      }
      return { last, reqId };
    };

    const bigPrefix = "user:u:" + "字".repeat(40) + ":";
    const shrinkingSnap = JSON.stringify({
      ...head,
      kind: "snapshot",
      requestId: "r-snap",
      cursor,
      complete: true,
      items: [
        { id: `${bigPrefix}100`, order: 0, revision: 0, role: "user", text: "a" },
        { id: `${bigPrefix}101`, order: 1, revision: 0, role: "user", text: "b" },
        { id: `${bigPrefix}110`, order: 2, revision: 0, role: "user", text: "c" },
        { id: `${bigPrefix}200`, order: 3, revision: 0, role: "user", text: "d" },
      ],
    });
    const dupShrunkSnap = JSON.stringify({
      ...head,
      kind: "snapshot",
      requestId: "r-dup",
      cursor,
      complete: true,
      items: [
        { id: `${bigPrefix}100`, order: 0, revision: 0, role: "user", text: "a" },
        { id: `${bigPrefix}101`, order: 1, revision: 0, role: "user", text: "b" },
        { id: `${bigPrefix}110`, order: 2, revision: 0, role: "user", text: "c" },
        { id: `${bigPrefix}100`, order: 3, revision: 0, role: "user", text: "dup" },
      ],
    });

    expect(decode(shrinkingSnap)).toMatchObject({ ok: true });
    expect(pushAll(shrinkingSnap, "host-to-client", 7).last.state).toBe("ok");
    expect(decode(dupShrunkSnap)).toMatchObject({ ok: false, code: "INVALID_FRAME" });
    expect(pushAll(dupShrunkSnap, "host-to-client", 7).last).toEqual({
      state: "err",
      code: "INVALID_FRAME",
    });

    const escapedAck =
      `{"format":"telar.conversation/1","instance":"${binding.instance}","surface":"${binding.surface}",` +
      `"seat":"${binding.seat}","generation":"${binding.generation}","kind":"ack",` +
      `"request\\u0049d":"\\u20ac\\uD83D\\uDE00\\u0072","cursor":{"epoch":"${"e".repeat(5_000)}","offset":42}}`;
    const decodedAck = decodeConversationFrame(escapedAck, {
      binding,
      direction: "client-to-host",
    });
    expect(decodedAck.ok).toBe(true);
    for (const chunkLen of [1, 3, 17]) {
      const streamed = pushAll(escapedAck, "client-to-host", chunkLen, "other-epoch");
      expect(streamed.last.state).toBe("ok");
      expect(streamed.reqId).toBe("€😀r");
      if (streamed.last.state === "ok") {
        expect(streamed.last.meta?.cursor).toEqual({ epoch: "", offset: 42 });
      }
      const matched = pushAll(escapedAck, "client-to-host", chunkLen, "e".repeat(5_000));
      expect(matched.last.state).toBe("ok");
      if (matched.last.state === "ok") {
        expect(matched.last.meta?.cursor).toEqual({ matched: true, offset: 42 });
      }
    }
  });
});
