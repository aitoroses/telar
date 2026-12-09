import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { scenario } from "../src/scenario.js";
import { checkQuery, type QueryFixture } from "../src/contract.js";
import {
  QueryError,
  answer,
  contract,
  defineClass,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  set,
  step,
  t,
  bindQuery,
  decodeQueryRows,
  defineInstallation,
  defineQuery,
  defineView,
  fakeRead,
  type Query,
  type QueryArg,
  type StandardSchema,
} from "../src/spec.js";
import { judgmentAccuracy } from "../src/std.js";

interface Fact {
  readonly kind: string;
  readonly case: string;
  readonly payload: unknown;
}

function trail(facts: readonly Fact[]): QueryFixture["select"] {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE facts (seq INTEGER PRIMARY KEY AUTOINCREMENT, batch_id TEXT NOT NULL,
    id TEXT NOT NULL, at_ms INTEGER NOT NULL, kind TEXT NOT NULL, case_id TEXT,
    spec_version TEXT NOT NULL, source TEXT NOT NULL, ref TEXT, method TEXT NOT NULL,
    payload TEXT NOT NULL)`);
  const insert = db.prepare(`INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version,
    source, method, payload) VALUES ('b-000001', :id, 0, :kind, :case, 'v', 'engine', 'test', :payload)`);
  facts.forEach((fact, i) => {
    const id = `f-${String(i + 1).padStart(6, "0")}`;
    insert.run({ id, kind: fact.kind, case: fact.case, payload: JSON.stringify(fact.payload) });
  });
  return (sql, params) => db.prepare(sql).all(params);
}

const judged: readonly Fact[] = [
  {
    kind: "check-observed",
    case: "c-000001",
    payload: { check: "release-ready.policy", args: { params: { thresholds: [0.8] } } },
  },
  {
    kind: "case-data-recorded",
    case: "c-000001",
    payload: {
      field: "answers",
      mode: "append",
      value: {
        question: "release-ready",
        questionVersion: "1",
        rung: 0,
        option: "yes",
        probability: 0.9,
      },
    },
  },
  {
    kind: "case-opened",
    case: "c-000002",
    payload: { protocol: "release-ready-override", data: { judgment: "c-000001" } },
  },
  { kind: "case-data-recorded", case: "c-000002", payload: { field: "option", value: "yes" } },
  { kind: "case-closed", case: "c-000002", payload: {} },
];

const nonEmpty: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (value) =>
      typeof value === "string" && value.length > 0
        ? { value }
        : { issues: [{ message: "expected a non-empty string" }] },
  },
};

const count: Query<{ readonly n: number }>["row"] = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (value) => {
      const n: unknown =
        typeof value === "object" && value !== null ? Reflect.get(value, "n") : undefined;
      return typeof n === "number"
        ? { value: { n } }
        : { issues: [{ message: "expected n", path: ["n"] }] };
    },
  },
};

type KindArgs = { readonly kind: QueryArg<string> };

const factsOfKind: Query<{ readonly n: number }, KindArgs> = {
  name: "facts-of-kind",
  args: { kind: { schema: nonEmpty, description: "a fact kind" } },
  sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: count,
};

const fakeFixture: QueryFixture<KindArgs> = {
  select: trail(judged),
  args: { kind: "case-data-recorded" },
  rows: [{ n: 2 }],
  invalidArgs: [{ args: { kind: "" }, path: ["kind"] }],
};

const rules = (violations: readonly { readonly rule: string }[]) =>
  [...new Set(violations.map((v) => v.rule))].toSorted();

describe("deprecated checkQuery keeps its pre-removal behavior", () => {
  it("passes std judgmentAccuracy on a trail with one confirmed confident answer", () => {
    const row = { question: "release-ready", questionVersion: "1", rung: 0 };
    const rows = [{ ...row, labelled: 1, correct: 1, unlabelled: 0, accuracy: 1 }];
    expect(checkQuery(judgmentAccuracy, { select: trail(judged), args: {}, rows })).toEqual([]);
  });

  it("passes a JS fake that takes one argument", () => {
    expect(checkQuery(factsOfKind, fakeFixture)).toEqual([]);
  });

  it("names the rule each broken query breaks", () => {
    const broken = (patch: Partial<Query<{ readonly n: number }, KindArgs>>) =>
      rules(checkQuery({ ...factsOfKind, ...patch }, fakeFixture));
    expect(broken({ name: "Facts" })).toEqual(["name"]);
    expect(broken({ sql: `${factsOfKind.sql} AND :other IS NULL` })).toEqual(["params"]);
    expect(broken({ sql: "SELECT COUNT(*) AS n FROM facts" })).toEqual(["params"]);
    expect(broken({ sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :x" })).toEqual(["params"]);
    expect(broken({ sql: "SELECT abs(random() % 1000000000) + 0 * length(:kind) AS n" })).toEqual([
      "pure",
      "rows",
    ]);
    const anything: StandardSchema<string> = {
      "~standard": { version: 1, vendor: "test", validate: (value) => ({ value: String(value) }) },
    };
    expect(broken({ args: { kind: { schema: anything } } })).toEqual(["args"]);
    expect(rules(checkQuery(factsOfKind, { ...fakeFixture, rows: [] }))).toEqual(["rows"]);
  });
});

const fixtureRoles = defineInstallation({
  name: "legacy",
  queries: [factsOfKind],
  spec: ({ name }) => buildSpec(name),
});

interface Callable {
  call(frame: { type: "call"; id: string; point: string; args: unknown }): unknown;
}

function callPoint(inst: Callable, point: string, args: unknown) {
  return inst.call({ type: "call", id: "p", point, args });
}

describe("deprecated Query API beside views", () => {
  it("defineQuery freezes a declaration and rejects bad names and empty SQL with QueryError", () => {
    const q = defineQuery({ name: "ids", sql: " SELECT 1 AS n ", row: count });
    expect(q).toMatchObject({ name: "ids", sql: "SELECT 1 AS n", args: {} });
    expect(Object.isFrozen(q)).toBe(true);
    expect(() => defineQuery({ name: "Bad Name", sql: "SELECT 1", row: count })).toThrow(
      QueryError,
    );
    expect(() => defineQuery({ name: "ids", sql: "  ", row: count })).toThrow(QueryError);
  });

  it("bindQuery decodes arguments and names the argument that fails", () => {
    expect(bindQuery(factsOfKind, { kind: "case-closed" })).toEqual({
      ok: true,
      sql: factsOfKind.sql,
      params: { kind: "case-closed" },
    });
    expect(bindQuery(factsOfKind, { kind: "" })).toMatchObject({
      ok: false,
      issues: [{ path: ["kind"] }],
    });
  });

  it("decodeQueryRows decodes rows and throws ROW_DECODE_ERROR on a bad row", () => {
    expect(decodeQueryRows(factsOfKind, [{ n: 2 }])).toEqual([{ n: 2 }]);
    expect(() => decodeQueryRows(factsOfKind, [{ n: "x" }])).toThrow(QueryError);
    expect(() => decodeQueryRows(factsOfKind, "nope")).toThrow(/expected an array of rows/);
  });

  it("answers install:query and install:query-rows for a declared query", () => {
    expect(
      callPoint(fixtureRoles, "install:query", { name: "facts-of-kind", args: ["case-closed"] }),
    ).toMatchObject({ type: "answer", value: { ok: true, params: { kind: "case-closed" } } });
    expect(
      callPoint(fixtureRoles, "install:query", { name: "facts-of-kind", args: [] }),
    ).toMatchObject({ type: "answer", value: { ok: false, code: "INVALID_QUERY_ARGS" } });
    expect(callPoint(fixtureRoles, "install:query", { name: "nope", args: [] })).toMatchObject({
      type: "answer",
      value: { ok: false, code: "UNKNOWN_QUERY" },
    });
    expect(
      callPoint(fixtureRoles, "install:query-rows", { name: "facts-of-kind", rows: [{ n: 2 }] }),
    ).toMatchObject({ type: "answer", value: [{ n: 2 }] });
  });

  it("maps a QueryError to an installation error frame", () => {
    expect(callPoint(fixtureRoles, "install:query-rows", { name: "nope", rows: [] })).toMatchObject(
      {
        type: "error",
        code: "UNKNOWN_QUERY",
      },
    );
    expect(
      callPoint(fixtureRoles, "install:query-rows", { name: "facts-of-kind", rows: [{ n: "x" }] }),
    ).toMatchObject({ type: "error", code: "ROW_DECODE_ERROR" });
  });

  it("still refuses a View row field without a column role when read through Read.query", () => {
    const unroled = defineView({
      name: "unroled",
      summary: "A view whose rows carry a field with no column role",
      sql: "SELECT 'a' AS id, 1 AS n",
      row: {
        "~standard": {
          version: 1,
          vendor: "test",
          validate: (value: unknown) => ({ value }),
        },
      },
      columns: { id: "id" },
      show: ["id"],
    });
    const read = fakeRead({ rows: { unroled: [{ id: "a", n: 1 }] } });
    expect(() => read.query(unroled, {})).toThrow(
      expect.objectContaining({ code: "MISSING_COLUMN_ROLE" }),
    );
  });

  it("keeps install:views to views only, so a legacy query never fails admission", () => {
    expect(callPoint(fixtureRoles, "install:views", {})).toMatchObject({
      type: "answer",
      value: { views: [], problems: [], sqls: {} },
    });
  });

  it("rejects a name declared twice among queries, and across views and queries", () => {
    expect(() =>
      defineInstallation({
        name: "dup",
        queries: [factsOfKind, factsOfKind],
        spec: ({ name }) => buildSpec(name),
      }),
    ).toThrow(QueryError);
    const view = { ...judgmentAccuracy, name: factsOfKind.name };
    expect(() =>
      defineInstallation({
        name: "dup",
        views: [view],
        queries: [factsOfKind],
        spec: ({ name }) => buildSpec(name),
      }),
    ).toThrow();
  });

  it("accepts a std view where a query is expected, in queries and in read.query", () => {
    const inst = defineInstallation({
      name: "mixed",
      queries: [judgmentAccuracy, factsOfKind],
      spec: ({ name }) => buildSpec(name),
    });
    expect(
      callPoint(inst, "install:query", { name: judgmentAccuracy.name, args: [] }),
    ).toMatchObject({ type: "answer", value: { ok: true } });
    const read = fakeRead({ rows: { "facts-of-kind": [{ n: 3 }] } });
    expect(read.query(factsOfKind, { kind: "case-closed" })).toEqual([{ n: 3 }]);
    expect(read.query(judgmentAccuracy, {})).toEqual([]);
  });
});

const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const decision = contract("decision", {
  approved: t.boolean(),
  note: t.string({ nonEmpty: true }),
});
const requestData = fields({
  title: t.string({ nonEmpty: true }),
  note: engine(t.optional(t.string({ nonEmpty: true }))),
});
const request = protocol("request", {
  data: requestData,
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("decide", {
      from: "open",
      to: "done",
      needs: [answer(reviewer, decision)],
      then: [set(requestData.note, fromAnswer("note"))],
    }),
  ],
});

function buildSpec(name: string) {
  return installation({
    name,
    roles: [reviewer],
    classes: [ops],
    root: request,
    protocols: [request],
    roster: { seating: {}, caps: {}, grants: {} },
  });
}

describe("deprecated TrailProof.query", () => {
  it("wires a declared query proof into install:test with the exact rows", () => {
    const inst = defineInstallation({
      name: "proofs",
      queries: [factsOfKind],
      spec: ({ name }) => buildSpec(name),
      test: (_cfg, spec) => [
        {
          scenario: scenario({ id: "proofs/t", title: "opens", spec })
            .open("$r", { protocol: request, data: { title: "Ship" } })
            .build(),
          proofs: [{ query: factsOfKind, args: { kind: "case-opened" }, rows: [{ n: 1 }] }],
        },
      ],
    });
    const cfg = inst.config({ name: "proofs" });
    const reply = inst.call({
      type: "call",
      id: "t",
      point: "install:test",
      args: { config: cfg },
    });
    expect(reply).toMatchObject({
      type: "answer",
      value: [
        {
          proofs: [
            {
              query: "facts-of-kind",
              sql: factsOfKind.sql,
              params: { kind: "case-opened" },
              rows: [{ n: 1 }],
            },
          ],
        },
      ],
    });
  });

  it("refuses a proof whose query the installation does not declare", () => {
    const inst = defineInstallation({
      name: "proofs",
      queries: [],
      spec: ({ name }) => buildSpec(name),
      test: (_cfg, spec) => [
        {
          scenario: scenario({ id: "proofs/t", title: "opens", spec })
            .open("$r", { protocol: request, data: { title: "Ship" } })
            .build(),
          proofs: [{ query: factsOfKind, args: { kind: "case-opened" }, rows: [{ n: 1 }] }],
        },
      ],
    });
    const cfg = inst.config({ name: "proofs" });
    expect(
      inst.call({ type: "call", id: "t", point: "install:test", args: { config: cfg } }),
    ).toMatchObject({ type: "error", code: "UNKNOWN_QUERY" });
  });
});
