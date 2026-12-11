import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { checkQuery, checkView, type QueryFixture, type ViewFixture } from "../src/contract.js";
import {
  admitView,
  defineQuery,
  defineView,
  guide,
  viewMeta,
  type Query,
  type QueryArg,
  type StandardSchema,
  type View,
  type ViewArg,
} from "../src/spec.js";
import { judgmentAccuracy, waivedFindings } from "../src/std.js";

interface Fact {
  readonly kind: string;
  readonly case: string;
  readonly batch?: string;
  readonly payload: unknown;
}

function trail(facts: readonly Fact[]): ViewFixture["select"] {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE facts (seq INTEGER PRIMARY KEY AUTOINCREMENT, batch_id TEXT NOT NULL,
    id TEXT NOT NULL, at_ms INTEGER NOT NULL, kind TEXT NOT NULL, case_id TEXT,
    spec_version TEXT NOT NULL, source TEXT NOT NULL, ref TEXT, method TEXT NOT NULL,
    payload TEXT NOT NULL)`);
  const insert = db.prepare(`INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version,
    source, method, payload) VALUES (:batch, :id, 0, :kind, :case, 'v', 'engine', 'test', :payload)`);
  facts.forEach((fact, i) => {
    const id = `f-${String(i + 1).padStart(6, "0")}`;
    insert.run({
      batch: fact.batch ?? "b-000001",
      id,
      kind: fact.kind,
      case: fact.case,
      payload: JSON.stringify(fact.payload),
    });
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

const count: View<{ readonly kind: string; readonly n: number }>["row"] = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (value) => {
      const kind: unknown =
        typeof value === "object" && value !== null ? Reflect.get(value, "kind") : undefined;
      const n: unknown =
        typeof value === "object" && value !== null ? Reflect.get(value, "n") : undefined;
      return typeof kind === "string" && typeof n === "number"
        ? { value: { kind, n } }
        : { issues: [{ message: "expected kind and n", path: ["n"] }] };
    },
  },
};

type KindArgs = { readonly kind: ViewArg<string> };

const factsOfKind: View<{ readonly kind: string; readonly n: number }, KindArgs> = defineView({
  name: "facts-of-kind",
  summary: "Count facts of one kind",
  args: { kind: { schema: nonEmpty, description: "a fact kind" } },
  sql: "SELECT :kind AS kind, COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: count,
  columns: { kind: "id", n: "count" },
  show: ["kind", "n"],
  empty: guide`no facts of ${"kind"} yet`,
  next: ["telar cases --all"],
  examples: ["telar query facts-of-kind case-data-recorded"],
});

const fakeFixture: ViewFixture<KindArgs> = {
  select: trail(judged),
  args: { kind: "case-data-recorded" },
  rows: [{ kind: "case-data-recorded", n: 2 }],
  invalidArgs: [{ args: { kind: "" }, path: ["kind"] }],
};

const rules = (violations: readonly { readonly rule: string }[]) =>
  [...new Set(violations.map((v) => v.rule))].toSorted();

describe("checkView", () => {
  it("passes std judgmentAccuracy on a trail with one confirmed confident answer", () => {
    const row = { question: "release-ready", questionVersion: "1", rung: 0 };
    const rows = [{ ...row, labelled: 1, correct: 1, unlabelled: 0, accuracy: 1 }];
    expect(checkView(judgmentAccuracy, { select: trail(judged), args: {}, rows })).toEqual([]);
  });

  it("passes std waivedFindings and isolates the waived round and out-of-scope items", () => {
    const waivedTrail: readonly Fact[] = [
      {
        kind: "case-opened",
        case: "c-000001",
        batch: "b-1",
        payload: { protocol: "outcome", data: {} },
      },
      {
        kind: "case-opened",
        case: "c-000002",
        batch: "b-2",
        payload: { protocol: "reading", parent: "c-000001", data: { round: "r1" } },
      },
      {
        kind: "case-data-recorded",
        case: "c-000002",
        batch: "b-3",
        payload: {
          field: "findings",
          mode: "set",
          value: [{ title: "Fixed in round 1", detail: "reopened, not waived" }],
        },
      },
      {
        kind: "case-opened",
        case: "c-000003",
        batch: "b-4",
        payload: { protocol: "reading", parent: "c-000001", data: { round: "r2" } },
      },
      {
        kind: "case-data-recorded",
        case: "c-000003",
        batch: "b-5",
        payload: {
          field: "findings",
          mode: "set",
          value: [
            { title: "Unrelated cleanup", detail: "This cleanup is out of scope for this PR" },
            { title: "Minor naming nit", detail: "Prefer shorter helper name" },
          ],
        },
      },
      {
        kind: "answer-recorded",
        case: "c-000001",
        batch: "b-6",
        payload: {
          _tag: "AcceptWithWaiver",
          payload: { _tag: "AcceptWithWaiver", reason: "Acceptable risk for this release" },
        },
      },
      {
        kind: "case-data-recorded",
        case: "c-000001",
        batch: "b-6",
        payload: { field: "waivedRound", mode: "set", value: "r2" },
      },
    ];
    const rows = [
      {
        case: "c-000001",
        child: "c-000003",
        waiverFact: "f-000006",
        title: "Unrelated cleanup",
        scope: "out-of-scope",
        reason: "Acceptable risk for this release",
        detail: "This cleanup is out of scope for this PR",
      },
      {
        case: "c-000001",
        child: "c-000003",
        waiverFact: "f-000006",
        title: "Minor naming nit",
        scope: "unclassified",
        reason: "Acceptable risk for this release",
        detail: "Prefer shorter helper name",
      },
    ];
    expect(checkView(waivedFindings, { select: trail(waivedTrail), args: {}, rows })).toEqual([]);
  });

  it("detects guild-style accept waivers, skips non-waived accepts, and avoids mixed-waiver inflation", () => {
    const guildTrail: readonly Fact[] = [
      {
        kind: "case-opened",
        case: "c-000001",
        batch: "b-1",
        payload: { protocol: "outcome", data: {} },
      },
      {
        kind: "case-opened",
        case: "c-000002",
        batch: "b-2",
        payload: { protocol: "reading", parent: "c-000001", data: { round: "r1" } },
      },
      {
        kind: "case-data-recorded",
        case: "c-000002",
        batch: "b-3",
        payload: {
          field: "findings",
          mode: "set",
          value: [
            { title: "Unrelated refactor", detail: "Cleanup outside scope of this PR" },
            { title: "API response bug", detail: "Wrong status code, explicitly in scope" },
            { title: "Logging wording", detail: "Could phrase message more clearly" },
          ],
        },
      },
      {
        kind: "answer-recorded",
        case: "c-000001",
        batch: "b-4",
        payload: {
          payload: {
            _tag: "Accept",
            waiver:
              "The refactor is out of scope. The API response bug is in scope, but we are deferring it.",
          },
        },
      },
      { kind: "step-taken", case: "c-000001", batch: "b-4", payload: { step: "accept" } },
      {
        kind: "case-data-recorded",
        case: "c-000001",
        batch: "b-4",
        payload: { field: "waiverUsed", mode: "set", value: true },
      },
      {
        kind: "case-data-recorded",
        case: "c-000001",
        batch: "b-4",
        payload: { field: "waivedRound", mode: "set", value: "r1" },
      },
      {
        kind: "case-opened",
        case: "c-000010",
        batch: "b-5",
        payload: { protocol: "outcome", data: {} },
      },
      {
        kind: "case-opened",
        case: "c-000011",
        batch: "b-6",
        payload: { protocol: "reading", parent: "c-000010", data: { round: "r1" } },
      },
      {
        kind: "case-data-recorded",
        case: "c-000011",
        batch: "b-7",
        payload: {
          field: "findings",
          mode: "set",
          value: [{ title: "Clean", detail: "No waiver" }],
        },
      },
      {
        kind: "answer-recorded",
        case: "c-000010",
        batch: "b-8",
        payload: { payload: { _tag: "Accept" } },
      },
      { kind: "step-taken", case: "c-000010", batch: "b-8", payload: { step: "accept" } },
      {
        kind: "case-data-recorded",
        case: "c-000010",
        batch: "b-8",
        payload: { field: "waiverUsed", mode: "set", value: false },
      },
    ];
    const reason =
      "The refactor is out of scope. The API response bug is in scope, but we are deferring it.";
    const rows = [
      {
        case: "c-000001",
        child: "c-000002",
        waiverFact: "f-000004",
        title: "Unrelated refactor",
        scope: "out-of-scope",
        reason,
        detail: "Cleanup outside scope of this PR",
      },
      {
        case: "c-000001",
        child: "c-000002",
        waiverFact: "f-000004",
        title: "API response bug",
        scope: "in-scope",
        reason,
        detail: "Wrong status code, explicitly in scope",
      },
      {
        case: "c-000001",
        child: "c-000002",
        waiverFact: "f-000004",
        title: "Logging wording",
        scope: "unclassified",
        reason,
        detail: "Could phrase message more clearly",
      },
    ];
    expect(checkView(waivedFindings, { select: trail(guildTrail), args: {}, rows })).toEqual([]);
  });

  it("handles string finding elements, non-array sibling findings, and single-finding waiver reason", () => {
    const mixedTypesTrail: readonly Fact[] = [
      {
        kind: "case-opened",
        case: "c-000001",
        batch: "b-1",
        payload: { protocol: "outcome", data: {} },
      },
      {
        kind: "case-opened",
        case: "c-000002",
        batch: "b-2",
        payload: { protocol: "reading", parent: "c-000001", data: {} },
      },
      {
        kind: "case-data-recorded",
        case: "c-000002",
        batch: "b-3",
        payload: { field: "findings", mode: "set", value: "none" },
      },
      {
        kind: "case-opened",
        case: "c-000003",
        batch: "b-4",
        payload: { protocol: "reading", parent: "c-000001", data: {} },
      },
      {
        kind: "case-data-recorded",
        case: "c-000003",
        batch: "b-5",
        payload: { field: "findings", mode: "set", value: ["Adjacent cleanup", ""] },
      },
      {
        kind: "answer-recorded",
        case: "c-000001",
        batch: "b-6",
        payload: { payload: { _tag: "Accept", waiver: "Follow up later" } },
      },
      {
        kind: "case-opened",
        case: "c-000020",
        batch: "b-7",
        payload: { protocol: "outcome", data: {} },
      },
      {
        kind: "case-opened",
        case: "c-000021",
        batch: "b-8",
        payload: { protocol: "reading", parent: "c-000020", data: {} },
      },
      {
        kind: "case-data-recorded",
        case: "c-000021",
        batch: "b-9",
        payload: {
          field: "findings",
          mode: "set",
          value: [{ title: "Extra chore", detail: "Deferred" }],
        },
      },
      {
        kind: "answer-recorded",
        case: "c-000020",
        batch: "b-10",
        payload: { payload: { _tag: "Accept", waiver: "This single finding is out of scope" } },
      },
    ];
    const rows = [
      {
        case: "c-000001",
        child: "c-000003",
        waiverFact: "f-000006",
        title: "Adjacent cleanup",
        scope: "unclassified",
        reason: "Follow up later",
        detail: "",
      },
      {
        case: "c-000001",
        child: "c-000003",
        waiverFact: "f-000006",
        title: "(untitled finding)",
        scope: "unclassified",
        reason: "Follow up later",
        detail: "",
      },
      {
        case: "c-000020",
        child: "c-000021",
        waiverFact: "f-000010",
        title: "Extra chore",
        scope: "out-of-scope",
        reason: "This single finding is out of scope",
        detail: "Deferred",
      },
    ];
    expect(checkView(waivedFindings, { select: trail(mixedTypesTrail), args: {}, rows })).toEqual(
      [],
    );
  });

  it("passes a JS fake that takes one argument", () => {
    expect(checkView(factsOfKind, fakeFixture)).toEqual([]);
  });

  it("names the rule each broken view breaks", () => {
    const broken = (
      patch: Partial<View<{ readonly kind: string; readonly n: number }, KindArgs>>,
    ) => rules(checkView({ ...factsOfKind, ...patch }, fakeFixture));
    expect(broken({ name: "Facts" })).toEqual(["name"]);
    expect(broken({ sql: `${factsOfKind.sql} AND :other IS NULL` })).toEqual(["params"]);
    expect(broken({ sql: "SELECT 'k' AS kind, COUNT(*) AS n FROM facts" })).toEqual(["params"]);
    expect(broken({ sql: "SELECT :x AS kind, COUNT(*) AS n FROM facts WHERE kind = :x" })).toEqual([
      "params",
    ]);
    expect(
      broken({
        sql: "SELECT :kind AS kind, abs(random() % 1000000000) + 0 * length(:kind) AS n",
      }),
    ).toEqual(["pure", "rows"]);
    const anything: StandardSchema<string> = {
      "~standard": { version: 1, vendor: "test", validate: (value) => ({ value: String(value) }) },
    };
    expect(broken({ args: { kind: { schema: anything } } })).toEqual(["args"]);
    expect(broken({ show: ["n"] })).toEqual(["admit"]);
    expect(broken({ match: ["n"] })).toEqual(["admit"]);
    expect(broken({ examples: ["telar query facts-of-kind\u0085case-data-recorded"] })).toEqual([]);
    expect(broken({ examples: ["ls -la"] })).toEqual([]);
    expect(broken({ next: ["telar case <missing>"] })).toEqual(["admit"]);
    expect(broken({ columns: { kind: "id" } })).toEqual(["admit", "rows"]);
    expect(rules(checkView(factsOfKind, { ...fakeFixture, rows: [] }))).toEqual(["rows"]);
    expect(
      admitView({ ...factsOfKind, show: ["kind", "n", "a", "b", "c"] }).length,
    ).toBeGreaterThan(0);
  });

  it("defers example parsing to the CLI and checks row schema field coverage in admitView", () => {
    const eventRow = {
      "~standard": {
        version: 1 as const,
        vendor: "test",
        validate: (value: unknown) => ({ value }),
      },
      properties: { id: {}, title: {}, at: {}, raw: {} },
    };
    const withTime = defineView({
      name: "events",
      summary: "Events with roles",
      args: { kind: { schema: factsOfKind.args.kind.schema } },
      sql: "SELECT :kind AS id, 't' AS title, '2026-12-08T10:00:00Z' AS at, '{}' AS raw",
      row: eventRow,
      columns: { id: "id", title: "title", at: "time", raw: "json" },
      show: ["id", "title", "at"],
      match: ["title"],
      examples: [
        'telar query events "case-opened" --match "" --json',
        "telar query events case-opened --limit 9007199254740992 --json",
        "telar query events case-opened\u0085--json",
      ],
    });
    expect(admitView(withTime)).toEqual([]);
    expect(viewMeta(withTime).examples).toContain("telar query events case-opened\u0085--json");
    expect(admitView({ ...withTime, examples: ['telar query events "unclosed'] })).toEqual([]);
    expect(admitView({ ...withTime, examples: ["ls -la"] })).toEqual([]);
    expect(
      admitView({
        ...withTime,
        columns: { id: "id", title: "title", at: "time" },
        examples: ["telar query events case-opened"],
      }).some((p) => p.message.includes('"raw"')),
    ).toBe(true);
  });
});

describe("checkQuery (deprecated)", () => {
  type LegacyKindArgs = { readonly kind: QueryArg<string> };
  const legacyFactsOfKind: Query<{ readonly kind: string; readonly n: number }, LegacyKindArgs> =
    defineQuery({
      name: "legacy-facts-of-kind",
      args: { kind: { schema: nonEmpty, description: "a fact kind" } },
      sql: "SELECT :kind AS kind, COUNT(*) AS n FROM facts WHERE kind = :kind",
      row: count,
    });
  const legacyFixture: QueryFixture<LegacyKindArgs> = {
    select: trail(judged),
    args: { kind: "case-data-recorded" },
    rows: [{ kind: "case-data-recorded", n: 2 }],
    invalidArgs: [{ args: { kind: "" }, path: ["kind"] }],
  };

  it("passes legacy defineQuery and std judgmentAccuracy", () => {
    expect(checkQuery(legacyFactsOfKind, legacyFixture)).toEqual([]);
    const row = { question: "release-ready", questionVersion: "1", rung: 0 };
    expect(
      checkQuery(judgmentAccuracy, {
        select: trail(judged),
        args: {},
        rows: [{ ...row, labelled: 1, correct: 1, unlabelled: 0, accuracy: 1 }],
      }),
    ).toEqual([]);
  });

  it("reports name, args, params, rows, and purity violations", () => {
    const broken = (patch: Partial<typeof legacyFactsOfKind>) =>
      rules(checkQuery({ ...legacyFactsOfKind, ...patch }, legacyFixture));
    expect(broken({ name: "Bad_Name" })).toEqual(["name"]);
    expect(broken({ sql: "SELECT 'x' AS kind, 1 AS n" })).toEqual(["params"]);
    expect(broken({ sql: "SELECT :kind AS kind, 0 AS n" })).toEqual(["rows"]);
    expect(
      broken({
        sql: "SELECT :kind AS kind, abs(random() % 1000000000) + 0 * length(:kind) AS n",
      }),
    ).toEqual(["pure", "rows"]);
    expect(rules(checkQuery(legacyFactsOfKind, { ...legacyFixture, rows: [] }))).toEqual(["rows"]);
  });
});
