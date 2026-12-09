import { afterEach, describe, expect, it } from "vitest";
import {
  ViewError,
  defineQuery,
  defineView,
  fakeRead,
  hostWorldPowers,
  type StandardSchema,
} from "../src/spec.js";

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

  it("enforces View column roles on fakeRead().query while allowing legacy Query rows", () => {
    const read = fakeRead({
      rows: {
        "strict-ids": [{ id: "c-000001" }],
        "legacy-ids": [{ id: "c-000001" }],
      },
    });
    expectMissingColumnRole(() => read.query(strictView, {}));
    expect(read.query(legacyQuery, {})).toEqual([{ id: "c-000001", unexpected: true }]);
  });
});

const extraFieldRow: StandardSchema<{ readonly id: string; readonly unexpected: boolean }> = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (raw) => {
      const id: unknown =
        typeof raw === "object" && raw !== null ? Reflect.get(raw, "id") : undefined;
      return typeof id === "string"
        ? { value: { id, unexpected: true } }
        : { issues: [{ message: "id must be a string" }] };
    },
  },
};

const strictView = defineView({
  name: "strict-ids",
  summary: "Strict view",
  sql: "SELECT id FROM cases",
  row: extraFieldRow,
  columns: { id: "id" },
  show: ["id"],
});

const legacyQuery = defineQuery({
  name: "legacy-ids",
  sql: "SELECT id FROM cases",
  row: extraFieldRow,
});

function expectMissingColumnRole(fn: () => unknown): void {
  try {
    fn();
    expect.unreachable("expected ViewError(MISSING_COLUMN_ROLE)");
  } catch (err) {
    if (!(err instanceof ViewError)) expect.unreachable(`expected ViewError, got ${String(err)}`);
    expect(err.code).toBe("MISSING_COLUMN_ROLE");
  }
}

describe("hostWorldPowers().read.query", () => {
  const g = globalThis as Record<string, unknown>;
  afterEach(() => {
    delete g["__telar_read"];
  });

  it("enforces View column roles while allowing legacy Query rows", () => {
    g["__telar_read"] = () => JSON.stringify({ ok: true, value: [{ id: "c-000001" }] });
    expectMissingColumnRole(() => hostWorldPowers().read.query(strictView, {}));
    expect(hostWorldPowers().read.query(legacyQuery, {})).toEqual([
      { id: "c-000001", unexpected: true },
    ]);
  });
});
