import { describe, expect, it } from "vitest";
import { defineQuery, fakeRead, type StandardSchema } from "../src/spec.js";

interface IdRow {
  readonly id: string;
}

const idRow: StandardSchema<IdRow> = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (raw) => {
      const id: unknown =
        typeof raw === "object" && raw !== null ? Reflect.get(raw, "id") : undefined;
      return typeof id === "string"
        ? { value: { id } }
        : { issues: [{ message: "id must be a string" }] };
    },
  },
};

const caseIds = defineQuery({ name: "case-ids", sql: "SELECT id FROM cases", row: idRow });

describe("fakeRead", () => {
  it("answers read.query with the rows given for the query's name, decoded by its row schema", () => {
    const read = fakeRead({ rows: { "case-ids": [{ id: "c-000001" }] } });
    expect(read.query(caseIds, {})).toEqual([{ id: "c-000001" }]);
    expect(fakeRead().query(caseIds, {})).toEqual([]);
  });

  it("refuses a row its schema refuses", () => {
    const read = fakeRead({ rows: { "case-ids": [{ id: 7 }] } });
    expect(() => read.query(caseIds, {})).toThrow(/ROW_DECODE_ERROR|id must be a string/);
  });
});
