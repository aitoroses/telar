// Catalog 05. Long conversation (ADR 0005).
// Demands: parking, resuming and relieving a seat whose context is full.
// Roles: the user, and one topic seat at a time, bound to its case. The topic role's runtime is the world's.
// Work: one topic open for weeks. The user says something, the topic replies, and so on.
// World: a runtime whose seat keeps its session between turns. Its context is spent per reply, which the
// `context` bound counts.
// Trail: the engine's trail. Each topic case keeps the transcript; a relieving case names the one it relieves,
// and its seat reads that closed case's transcript, replies included.
// Human interface: the user's debt on the listening topic, paid with `telar answer`.
// Measures: replies per seat, how many seats the topic took, and the time between the user's words and the reply.
// Gaps: none. The prototype's gap (the handover never carried the replies) is closed by includePredecessor.
import { scenario } from "telar/scenario";
import {
  answer,
  append,
  bound,
  boundReached,
  contract,
  defineClass,
  defineInstallation,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  roleView,
  set,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const topicSeat = role("topic", { view: "lineage" });
const usersYes = defineClass("users-yes", { authorized: [user] });

const said = contract("said", t.union({ Say: { text: nonEmpty } }));
const turn = contract(
  "turn",
  t.union({ Reply: { text: nonEmpty }, HandOver: { summary: nonEmpty } }),
);
const line = contract("line", { who: t.enum(["user", "topic"]), text: nonEmpty });

const DAY_MS = 24 * 60 * 60 * 1000;

const topicData = fields({
  title: nonEmpty,
  ask: nonEmpty,
  previousCase: t.optional(nonEmpty),
  transcript: engine(t.array(line), { default: [] }),
  summary: engine(t.optional(nonEmpty)),
});

/** One seat's stretch of the topic. It starts on the user's words and ends when its seat hands over. */
const topic = protocol("topic", {
  states: ["thinking", "listening", "relieved"],
  start: "thinking",
  final: ["relieved"],
  data: topicData,
  predecessor: { field: topicData.previousCase },
  roleViews: [roleView(topicSeat, "lineage", { includePredecessor: true })],
  steps: [
    step("reply", {
      from: "thinking",
      to: "listening",
      needs: [answer(topicSeat, turn, ["Reply"])],
      then: [append(topicData.transcript, { who: "topic", text: fromAnswer("text") })],
      bound: bound("context", { max: 2, onLimit: topicSeat }),
    }),
    step("say", {
      from: "listening",
      to: "thinking",
      needs: [answer(user, said, ["Say"])],
      then: [append(topicData.transcript, { who: "user", text: fromAnswer("text") })],
    }),
    step("hand-over", {
      from: "thinking",
      to: "relieved",
      needs: [answer(topicSeat, turn, ["HandOver"]), boundReached("reply")],
      then: [set(topicData.summary, fromAnswer("summary"))],
    }),
  ],
});

export const conversation = defineInstallation({
  name: "conversation",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user, topicSeat],
      classes: [usersYes],
      root: topic,
      protocols: [topic],
      roster: { seating: {}, bindings: { user: { by: "all" } }, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "conversation/parks-and-resumes",
      title: "the topic's seat parks between the user's words and the same seat resumes days later",
      stories: ["catalog-05"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$t", {
        protocol: topic,
        data: { title: "pricing", ask: "Think through pricing with me." },
      })
      .bindSeat("$user", { binding: "all", role: user })
      .bindSeat("$seat", { binding: "case", role: topicSeat, case: "$t" })
      .answer(
        { case: "$t", seat: "$seat", payload: { _tag: "Reply", text: "Start from cost." } },
        {
          expect: {
            states: { $t: "listening" },
            seatDebts: { $seat: [], $user: [{ case: "$t", shape: said }] },
          },
        },
      )
      .clock(
        { advanceMs: 7 * DAY_MS },
        { expect: { states: { $t: "listening" }, seatDebts: { $seat: [] } } },
      )
      .answer(
        { case: "$t", seat: "$user", payload: { _tag: "Say", text: "What about annual plans?" } },
        {
          expect: {
            states: { $t: "thinking" },
            seatDebts: { $seat: [{ case: "$t", shape: turn }], $user: [] },
          },
        },
      )
      .answer(
        { case: "$t", seat: "$seat", payload: { _tag: "Reply", text: "Two months free." } },
        {
          expect: {
            states: { $t: "listening" },
            data: {
              $t: {
                transcript: [
                  { who: "topic", text: "Start from cost." },
                  { who: "user", text: "What about annual plans?" },
                  { who: "topic", text: "Two months free." },
                ],
              },
            },
            trail: {
              scope: "all",
              counts: [
                { match: { kind: "seat-bound" }, equals: 2 },
                { match: { kind: "answer-recorded", seat_id: "$seat" }, equals: 2 },
              ],
              absent: [{ kind: "seat-closed" }],
            },
          },
        },
      )
      .build(),
    scenario({
      id: "conversation/relieved-with-its-conversation",
      title:
        "a seat whose context is full hands over, and the fresh seat reads the whole conversation, replies included",
      stories: ["catalog-05"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$t1", {
        protocol: topic,
        data: { title: "pricing", ask: "Think through pricing with me." },
      })
      .bindSeat("$user", { binding: "all", role: user })
      .bindSeat("$s1", { binding: "case", role: topicSeat, case: "$t1" })
      .answer({ case: "$t1", seat: "$s1", payload: { _tag: "Reply", text: "Start from cost." } })
      .answer({
        case: "$t1",
        seat: "$user",
        payload: { _tag: "Say", text: "What about annual plans?" },
      })
      .answer({ case: "$t1", seat: "$s1", payload: { _tag: "Reply", text: "Two months free." } })
      .answer({ case: "$t1", seat: "$user", payload: { _tag: "Say", text: "And for students?" } })
      .answer(
        { case: "$t1", seat: "$s1", payload: { _tag: "Reply", text: "Half price." } },
        {
          expect: {
            result: { ok: false, code: "BOUND_REACHED" },
            states: { $t1: "thinking" },
            seatDebts: { $s1: [{ case: "$t1", shape: turn }] },
            debts: { $t1: { topic: { shape: turn, variants: ["HandOver"] } } },
            trail: { contains: [{ kind: "bound-limit-reached", case_id: "$t1" }] },
          },
        },
      )
      .answer(
        {
          case: "$t1",
          seat: "$s1",
          payload: { _tag: "HandOver", summary: "Cost-plus; annual is two months free." },
        },
        { expect: { states: { $t1: "relieved" }, phases: { $t1: "closed" } } },
      )
      .closeSeat("$s1", {
        expect: { trail: { contains: [{ kind: "seat-closed", seat_id: "$s1" }] } },
      })
      .open("$t2", {
        protocol: topic,
        data: { title: "pricing", ask: "And for students?", previousCase: "$t1" },
      })
      .bindSeat(
        "$s2",
        { binding: "case", role: topicSeat, case: "$t2" },
        {
          expect: {
            seatDebts: { $s2: [{ case: "$t2", shape: turn }] },
            views: {
              $s2: {
                visibleCases: ["$t2", "$t1"],
                caseData: {
                  $t1: {
                    summary: "Cost-plus; annual is two months free.",
                    transcript: [
                      { who: "topic", text: "Start from cost." },
                      { who: "user", text: "What about annual plans?" },
                      { who: "topic", text: "Two months free." },
                      { who: "user", text: "And for students?" },
                    ],
                  },
                },
              },
            },
          },
        },
      )
      .answer(
        { case: "$t2", seat: "$s1", payload: { _tag: "Reply", text: "Half price." } },
        { expect: { result: { ok: false, code: "SEAT_CLOSED" }, states: { $t2: "thinking" } } },
      )
      .answer(
        { case: "$t2", seat: "$s2", payload: { _tag: "Reply", text: "Half price." } },
        {
          expect: {
            states: { $t1: "relieved", $t2: "listening" },
            data: { $t2: { transcript: [{ who: "topic", text: "Half price." }] } },
          },
        },
      )
      .build(),
  ],
});

export const { declare, call } = conversation;
