import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PluginCallError, decodeSendHookArgs, decodeSendVerdict } from "../src/spec.js";

const REPO_ROOT = join(import.meta.dirname, "..", "..", "..");

// The same file telar-scenario's t6a_send_hook test pins `to_hook_args` and `from_wire_value` to.
const doc: unknown = JSON.parse(
  readFileSync(join(REPO_ROOT, "docs", "design", "examples", "std-send-hook-vectors.json"), "utf8"),
);
const list = (key: string): readonly unknown[] => {
  const value: unknown =
    typeof doc === "object" && doc !== null ? Reflect.get(doc, key) : undefined;
  return Array.isArray(value) ? value : [];
};
const field = (value: unknown, key: string): unknown =>
  typeof value === "object" && value !== null ? Reflect.get(value, key) : undefined;
const fixture = {
  vectors: list("vectors").map((vec) => ({
    name: String(field(vec, "name")),
    args: field(vec, "args"),
    verdict: field(vec, "verdict"),
  })),
  malformedVerdicts: list("malformedVerdicts"),
};

const message = {
  subject: { _tag: "Message", message: "f-000001", messageKind: "ask-brief" },
  case: { id: "c-000001", protocol: "conversation" },
  toRole: "user",
  seat: { id: "s-000001", role: "user", labels: {} },
  rendered: "",
};

function codeOf(read: () => unknown): string | undefined {
  try {
    read();
    return undefined;
  } catch (err) {
    return err instanceof PluginCallError ? `${err.code}: ${err.message}` : String(err);
  }
}

describe("send hook wire (std-send-hook-vectors.json)", () => {
  it("decodes every vector's args and verdict to exactly the wire value telar-core writes", () => {
    expect(fixture.vectors.length).toBe(6);
    expect(fixture.malformedVerdicts.length).toBe(6);
    for (const vec of fixture.vectors) {
      expect(decodeSendHookArgs(vec.args), vec.name).toStrictEqual(vec.args);
      expect(decodeSendVerdict(vec.verdict), vec.name).toStrictEqual(vec.verdict);
    }
  });

  it("refuses every malformed verdict telar-core refuses", () => {
    for (const bad of fixture.malformedVerdicts) {
      expect(
        codeOf(() => decodeSendVerdict(bad)),
        JSON.stringify(bad),
      ).toMatch(/^INVALID_VERDICT: /);
    }
  });

  it("refuses args telar-core never writes, naming the field", () => {
    const cases: readonly [unknown, string][] = [
      [null, "args: expected an object"],
      [{ ...message, extra: 1 }, "args.extra: unexpected field"],
      [{ ...message, toRole: "" }, "args.toRole: must not be empty"],
      [{ ...message, rendered: 1 }, "args.rendered: expected a string"],
      [
        { ...message, subject: { _tag: "Draft", shape: "s", origin: { _tag: "Step", step: "x" } } },
        "args.subject.origin: unexpected field",
      ],
      [
        {
          ...message,
          subject: { ...message.subject, origin: { _tag: "Step", step: "x", extra: 1 } },
        },
        "args.subject.origin.extra: unexpected field",
      ],
      [
        { ...message, subject: { ...message.subject, origin: { _tag: "Other" } } },
        'args.subject.origin._tag: expected "Step" or "Seat"',
      ],
      [
        { ...message, subject: { _tag: "Other" } },
        'args.subject._tag: expected "Message" or "Draft"',
      ],
      [
        { ...message, case: { id: "c-1", protocol: "p", scope: "" } },
        "args.case.scope: must not be empty",
      ],
      [
        { ...message, seat: { ...message.seat, labels: { a: 1 } } },
        "args.seat.labels.a: expected a string",
      ],
    ];
    for (const [raw, why] of cases) {
      expect(codeOf(() => decodeSendHookArgs(raw))).toBe(`INVALID_INPUT: ${why}`);
    }
  });
});
