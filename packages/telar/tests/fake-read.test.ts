import { describe, expect, it } from "vitest";
import { defineQuery, defineView, fakeRead, type StandardSchema } from "../src/spec.js";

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

const caseIds = defineView({
  name: "case-ids",
  summary: "List case ids",
  sql: "SELECT id FROM cases",
  row: idRow,
  columns: { id: "id" },
  show: ["id"],
});

describe("fakeRead", () => {
  it("answers read.query with the rows given for the query's name, decoded by its row schema", () => {
    const legacyCaseIds = defineQuery({
      name: "legacy-case-ids",
      sql: "SELECT id FROM cases",
      row: idRow,
    });
    const read = fakeRead({
      rows: { "case-ids": [{ id: "c-000001" }], "legacy-case-ids": [{ id: "c-000002" }] },
    });
    expect(read.query(caseIds, {})).toEqual([{ id: "c-000001" }]);
    expect(read.query(legacyCaseIds, {})).toEqual([{ id: "c-000002" }]);
    expect(fakeRead().query(caseIds, {})).toEqual([]);
  });

  it("refuses a row its schema refuses", () => {
    const read = fakeRead({ rows: { "case-ids": [{ id: 7 }] } });
    expect(() => read.query(caseIds, {})).toThrow(/ROW_DECODE_ERROR|id must be a string/);
  });

  it("answers read.rules with the given rules and defaults to an empty object", () => {
    expect(fakeRead().rules()).toEqual({});
    const rules = { projects: { demo: { repos: [{ id: "app", defaultBranch: "main" }] } } };
    expect(fakeRead({ rules }).rules()).toEqual(rules);
  });

  it("answers read.instanceCase with configured metadata and defaults to exists: false", () => {
    expect(fakeRead().instanceCase("alpha", "c-000001")).toEqual({ exists: false });
    const read = fakeRead({
      instanceCases: {
        alpha: {
          "c-000001": { exists: true, phase: "open", state: "working", waitingOn: ["lead"] },
          "c-000002": { exists: true, phase: "closed", state: "done", waitingOn: [] },
        },
      },
    });
    expect(read.instanceCase("alpha", "c-000001")).toEqual({
      exists: true,
      phase: "open",
      state: "working",
      waitingOn: ["lead"],
    });
    expect(read.instanceCase("alpha", "c-000002")).toEqual({
      exists: true,
      phase: "closed",
      state: "done",
      waitingOn: [],
    });
    expect(read.instanceCase("alpha", "c-999999")).toEqual({ exists: false });
    expect(read.instanceCase("beta", "c-000001")).toEqual({ exists: false });
  });
});
