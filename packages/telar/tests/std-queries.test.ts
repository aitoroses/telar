import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { checkQuery, type QueryFixture } from "../src/contract.js";
import { decodeQueryRows } from "../src/query.js";
import { caseSpend, caseStory, cases } from "../src/std.js";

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

function trail(log: readonly Fact[] = facts): QueryFixture["select"] {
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
  log.forEach((fact, i) => {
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

const opened = (id: string, parent: string | null): Fact => ({
  kind: "case-opened",
  case: id,
  at: 0,
  source: "engine",
  method: "open",
  payload: { case_id: id, protocol: "outcome", ...(parent === null ? {} : { parent }) },
});

const bound = (seat: string, role: string): Fact => ({
  kind: "seat-bound",
  case: null,
  at: 0,
  source: "cli",
  method: "bind",
  payload: { seat_id: seat, role, binding: { kind: "all" } },
});

const iso = (s: number) => new Date(s * 1000).toISOString();

const turn = (seat: string, from: number, to: number, usd?: number): Fact => ({
  kind: "work-recorded",
  case: null,
  at: to * 1000,
  source: "runner",
  method: "work",
  payload: {
    seat_id: seat,
    started_at: iso(from),
    ended_at: iso(to),
    evidence: { readings: usd === undefined ? {} : { usd } },
  },
});

const legacyTurn = (seat: string, from: number, to: number, usd: number): Fact => ({
  kind: "work-recorded",
  case: null,
  at: to * 1000,
  source: "runner",
  method: "work",
  payload: { seat_id: seat, started_at: iso(from), ended_at: iso(to), readings: { usd } },
});

const answer = (seat: string, id: string, at: number): Fact => ({
  kind: "answer-recorded",
  case: id,
  at: at * 1000,
  source: "seat",
  method: "answer",
  payload: { case_id: id, seat_id: seat },
});

const LEAD = "s-000001";
const BUILDER = "s-000002";
const REVIEWER = "s-000003";
const IDLE = "s-000004";

const spendFacts: readonly Fact[] = [
  opened("c-000010", null),
  opened("c-000011", "c-000010"),
  opened("c-000012", "c-000011"),
  opened("c-000020", null),
  bound(LEAD, "lead"),
  bound(BUILDER, "builder"),
  bound(REVIEWER, "reviewer"),
  bound(IDLE, "lead"),
  turn(LEAD, 0, 10, 1),
  answer(LEAD, "c-000010", 5),
  turn(LEAD, 100, 110, 1),
  answer(LEAD, "c-000010", 105),
  answer(LEAD, "c-000020", 106),
  turn(LEAD, 200, 210),
  turn(BUILDER, 300, 310, 4),
  answer(BUILDER, "c-000012", 305),
  turn(BUILDER, 400, 410, 8),
  answer(BUILDER, "c-000011", 469),
  turn(BUILDER, 500, 510, 16),
  answer(BUILDER, "c-000011", 571),
  turn(REVIEWER, 600, 610, 2),
  answer(REVIEWER, "c-000011", 700),
  legacyTurn(REVIEWER, 900, 910, 0.25),
  answer(REVIEWER, "c-000012", 905),
  turn(IDLE, 800, 810, 32),
];

const spend = (share: string, role: string, seat: string, turns: number, usd: number) => ({
  share,
  role,
  seat,
  turns,
  usd,
});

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

  it("case-spend splits each turn across the cases its seat answered and keeps the rest unattributed", () => {
    const rows = [
      spend("case", "lead", LEAD, 2, 1.5),
      spend("descendants", "builder", BUILDER, 2, 12),
      spend("descendants", "reviewer", REVIEWER, 1, 0.25),
      spend("unattributed", "builder", BUILDER, 1, 16),
      spend("unattributed", "lead", LEAD, 1, 0),
      spend("unattributed", "reviewer", REVIEWER, 1, 2),
    ];
    const fixture = {
      select: trail(spendFacts),
      args: { case: "c-000010" },
      rows,
      invalidArgs: [{ args: { case: "c-2" }, path: ["case"] }],
    };
    expect(checkQuery(caseSpend, fixture)).toEqual([]);
  });

  it("case-spend conserves the trail's spend with each answering seat's unattributed and the never-answering seats", () => {
    const select = trail(spendFacts);
    const ids = ["c-000010", "c-000011", "c-000012", "c-000020"];
    const all = ids.flatMap((id) =>
      decodeQueryRows(caseSpend, select(caseSpend.sql, { case: id })),
    );
    const unattributed = new Map(
      all.filter((row) => row.share === "unattributed").map((row) => [row.seat, row.usd]),
    );
    const attributed = all
      .filter((row) => row.share === "case")
      .reduce((sum, row) => sum + row.usd, 0);
    const never = select(
      `SELECT SUM(json_extract(w.payload, '$.evidence.readings.usd')) AS usd FROM facts w
       WHERE w.kind = 'work-recorded' AND NOT EXISTS (SELECT 1 FROM facts a
         WHERE a.kind = 'answer-recorded' AND json_extract(a.payload, '$.seat_id') = json_extract(w.payload, '$.seat_id'))`,
      {},
    );
    expect(never).toEqual([{ usd: 32 }]);
    const total = [...unattributed.values()].reduce((sum, usd) => sum + usd, attributed);
    expect(total + 32).toBe(64.25);
  });
});
