import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { checkQuery, type QueryFixture } from "../src/contract.js";
import { caseStory, cases } from "../src/std.js";

type Cell = string | number | null;

interface Fact {
  readonly kind: string;
  readonly case: string | null;
  readonly at: number;
  readonly source: string;
  readonly method: string;
  readonly payload: unknown;
}

const facts: readonly Fact[] = [
  {
    kind: "case-opened",
    case: "c-000001",
    at: 1000,
    source: "cli",
    method: "open",
    payload: { case_id: "c-000001", protocol: "request", origin: { kind: "external" } },
  },
  {
    kind: "seat-bound",
    case: null,
    at: 1000,
    source: "cli",
    method: "bind",
    payload: { seat_id: "s-000001", role: "reviewer", binding: { kind: "all" } },
  },
  {
    kind: "case-opened",
    case: "c-000002",
    at: 2000,
    source: "engine",
    method: "effect",
    payload: {
      case_id: "c-000002",
      protocol: "review",
      parent: "c-000001",
      origin: { kind: "child-effect", parent_case_id: "c-000001", parent_step: "ask" },
    },
  },
  {
    kind: "message-delivered",
    case: "c-000002",
    at: 2500,
    source: "engine",
    method: "deliver",
    payload: { case_id: "c-000002", message: "f-000003", seat_id: "s-000001", attempt: 1 },
  },
  {
    kind: "answer-recorded",
    case: "c-000002",
    at: 3000,
    source: "seat",
    method: "answer",
    payload: { case_id: "c-000002", seat_id: "s-000001", role: "reviewer", shape: "decision" },
  },
  {
    kind: "step-taken",
    case: "c-000002",
    at: 3000,
    source: "engine",
    method: "step",
    payload: { case_id: "c-000002", step: "decide", from: "asked", to: "done", visit: 1 },
  },
  {
    kind: "case-closed",
    case: "c-000002",
    at: 3000,
    source: "engine",
    method: "close",
    payload: { case_id: "c-000002", state: "done" },
  },
];

const readModel: Readonly<Record<string, readonly (readonly Cell[])[]>> = {
  cases: [
    ["c-000001", "request", null, "open", "open", "{}"],
    ["c-000002", "review", "c-000001", "done", "closed", "{}"],
  ],
  debts: [
    ["c-000001", "reviewer", "decision", null, 1, null, null, null],
    ["c-000001", "reviewer", "decision", null, 1, null, null, null],
    ["c-000001", "lead", "approval", null, 0, null, null, null],
  ],
  clock: [[5000]],
};

function trail(): QueryFixture["select"] {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE facts (seq INTEGER PRIMARY KEY AUTOINCREMENT, batch_id TEXT NOT NULL,
    id TEXT NOT NULL, at_ms INTEGER NOT NULL, kind TEXT NOT NULL, case_id TEXT,
    spec_version TEXT NOT NULL, source TEXT NOT NULL, ref TEXT, method TEXT NOT NULL,
    payload TEXT NOT NULL);
    CREATE TABLE cases (id, protocol, parent, state, phase, data);
    CREATE TABLE debts (case_id, role, shape, variants, waiting, seat_label, message, bound_reached);
    CREATE TABLE clock (now_ms);`);
  const insert = db.prepare(`INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version,
    source, method, payload) VALUES ('b-000001', :id, :at, :kind, :case, 'v', :source, :method, :payload)`);
  facts.forEach((fact, i) => {
    const id = `f-${String(i + 1).padStart(6, "0")}`;
    const { kind, at, source, method } = fact;
    insert.run({
      id,
      at,
      kind,
      case: fact.case,
      source,
      method,
      payload: JSON.stringify(fact.payload),
    });
  });
  for (const [table, rows] of Object.entries(readModel)) {
    for (const row of rows) {
      db.prepare(`INSERT INTO ${table} VALUES (${row.map(() => "?").join(", ")})`).run(...row);
    }
  }
  return (sql, params) => db.prepare(sql).all(params);
}

const story = (
  seq: number,
  when: number,
  kind: string,
  who: string,
  what: string,
  why: string,
) => ({
  seq,
  id: `f-${String(seq).padStart(6, "0")}`,
  when,
  kind,
  who,
  what,
  why,
});

describe("std queries", () => {
  it("cases lists each case with its time in state and the roles it waits on", () => {
    const rows = [
      {
        case: "c-000001",
        protocol: "request",
        state: "open",
        phase: "open",
        parent: null,
        enteredAt: 1000,
        timeInStateMs: 4000,
        waitingOn: ["reviewer"],
      },
      {
        case: "c-000002",
        protocol: "review",
        state: "done",
        phase: "closed",
        parent: "c-000001",
        enteredAt: 3000,
        timeInStateMs: 0,
        waitingOn: [],
      },
    ];
    expect(checkQuery(cases, { select: trail(), args: {}, rows })).toEqual([]);
  });

  it("case-story tells one case's facts as who did what and why", () => {
    const rows = [
      story(
        3,
        2000,
        "case-opened",
        "engine",
        "opened review c-000002 under c-000001",
        "step ask on c-000001",
      ),
      story(
        4,
        2500,
        "message-delivered",
        "reviewer (s-000001)",
        "delivered f-000003 (attempt 1)",
        "deliver",
      ),
      story(5, 3000, "answer-recorded", "reviewer (s-000001)", "answered decision", "answer"),
      story(6, 3000, "step-taken", "engine", "step decide: asked -> done (visit 1)", "step"),
      story(7, 3000, "case-closed", "engine", "closed in state done", "close"),
    ];
    const fixture = {
      select: trail(),
      args: { case: "c-000002" },
      rows,
      invalidArgs: [{ args: { case: "c-2" }, path: ["case"] }],
    };
    expect(checkQuery(caseStory, fixture)).toEqual([]);
  });
});
