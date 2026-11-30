import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { checkQuery, type QueryFixture } from "../src/contract.js";
import type { Query, QueryArg, StandardSchema } from "../src/spec.js";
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

describe("checkQuery", () => {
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
