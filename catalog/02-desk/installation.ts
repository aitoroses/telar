// Catalog 02. One User's desk (ADR 0005).
// Demands: a host owing a reply to each message; a case the clock opens.
// Roles: the user at the desk, and a topic seat hosting each topic, bound to its case. No role has a runtime.
// Work: topics. The user opens one and talks to its host; each message is owed its own reply.
// World: a clock. A reply not given within a day is noticed and the message is delivered again.
// Trail: the engine's trail. A topic's messages and the replies acked to each of them are its conversation.
// Human interface: `telar order` opens a topic, `telar say` sends its host a message, and each reply is
// recorded on the topic, which the user's desk sees.
// Measures: replies owed against given per topic, and the time from a message to its reply.
// Gaps: clockOpensCase, a test that must fail (no time trigger in the spec, and the endless calendar loop is refused).
import { bindCase, bindMessage, scenario } from "telar/scenario";
import {
  type InstallationTest,
  ack,
  answer,
  check,
  contract,
  defineClass,
  defineInstallation,
  fields,
  guide,
  installation,
  message,
  openChild,
  protocol,
  redeliver,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const HOUR_MS = 60 * 60 * 1000;
const user = role("user", { view: "all" });
const host = role("topic", { view: "lineage" });
const usersYes = defineClass("users-yes", { authorized: [user] });

const reply = contract("reply", { text: nonEmpty });
/** The user's word to a topic's host. Its ack is an answer: the host owes a reply to each one. */
const say = message("say", {
  payload: contract("said", { text: nonEmpty }),
  template: ({ text }) => guide`${text}`,
  ack: ack.answer({ shape: reply, within: 24 * HOUR_MS, onMiss: [redeliver()] }),
});
const closing = contract("closing", t.union({ Close: {} }));

const topic = protocol("topic", {
  states: ["open", "closed"],
  start: "open",
  final: ["closed"],
  data: fields({ title: nonEmpty }),
  steps: [
    step("close", {
      from: "open",
      to: "closed",
      needs: [answer(user, closing, ["Close"])],
      optional: true,
    }),
  ],
});

/**
 * Gap: a case the clock opens. No step fires on a date, and the calendar loop a ritual needs has no
 * bound, so telar refuses it. When telar closes the gap, this test fails as "passed": move it into
 * the desk.
 */
function clockOpensCase(): InstallationTest {
  const clockAt = check("clock.at", { input: contract("clock-at-input", { at: nonEmpty }) });
  const held = contract("held", t.union({ Held: {} }));
  const stopping = contract("stopping", t.union({ Stop: {} }));

  const ritual = protocol("ritual", {
    states: ["due", "held"],
    start: "due",
    final: ["held"],
    data: fields({ at: nonEmpty }),
    steps: [step("hold", { from: "due", to: "held", needs: [answer(host, held, ["Held"])] })],
  });

  const calendarData = fields({ at: nonEmpty });
  /** A weekly review repeats for as long as the desk lives: its loop has no bound, and should need none. */
  const calendar = protocol("calendar", {
    states: ["waiting", "due", "stopped"],
    start: "waiting",
    final: ["stopped"],
    data: calendarData,
    children: [ritual],
    steps: [
      step("come", {
        from: "waiting",
        to: "due",
        needs: [clockAt({ at: calendarData.at })],
        then: [openChild(ritual, { for: host, data: { at: calendarData.at } })],
      }),
      step("wait", { from: "due", to: "waiting" }),
      step("stop", {
        from: "waiting",
        to: "stopped",
        needs: [answer(user, stopping, ["Stop"])],
        optional: true,
      }),
    ],
  });

  const spec = installation({
    name: "rituals",
    governedBy: usersYes,
    roles: [user, host],
    classes: [usersYes],
    root: calendar,
    protocols: [calendar, ritual],
    roster: { seating: {}, caps: {}, grants: {} },
  });
  return {
    scenario:
  scenario({
    id: "rituals/the-clock-opens-the-review",
    title: "when Monday 09:00 comes, the clock alone opens that week's review",
    stories: ["catalog-02"],
    spec,
    world: { clockStart: "2026-11-29T09:00:00Z" },
  })
    .open("$cal", { protocol: calendar, data: { at: "2026-11-30T09:00:00Z" } })
    .clock(
      { at: "2026-11-30T09:00:00Z" },
      {
        bind: { $r: bindCase(ritual, { parent: "$cal" }) },
        expect: { states: { $r: "due" }, data: { $r: { at: "2026-11-30T09:00:00Z" } } },
      },
    )
    .build(),
    failsWith: "[UNBOUNDED_CYCLE]: protocol contains a directed cycle without a bound",
  };
}

export const desk = defineInstallation({
  name: "desk",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user, host],
      classes: [usersYes],
      root: topic,
      protocols: [topic],
      messages: [say],
      roster: { seating: {}, bindings: { user: { by: "all" } }, caps: {}, grants: {} },
    }),
  test: () => [clockOpensCase()],
  pack: (_cfg, spec) => {
    const opened = (id: string, title: string) =>
      scenario({
        id,
        title,
        stories: ["catalog-02"],
        spec,
        world: { clockStart: "2026-01-01T00:00:00Z" },
      })
        .open("$t", { protocol: topic, data: { title: "Monday's one-to-one" } })
        .bindSeat("$user", { binding: "all", role: user })
        .bindSeat("$host", { binding: "case", role: host, case: "$t" })
        .message(
          {
            case: "$t",
            seat: "$user",
            toRole: host,
            messageKind: say,
            payload: { text: "Add the budget." },
          },
          {
            bind: { $m1: bindMessage(say, { case: "$t", index: 0 }) },
            expect: {
              debts: { $t: { topic: { message: "$m1", shape: reply }, user: { shape: closing } } },
              trail: {
                contains: [{ kind: "message-delivered", message: "$m1", seat_id: "$host" }],
              },
            },
          },
        );
    return [
      opened(
        "desk/a-reply-for-each-message",
        "two messages are owed two replies, and each reply pays only its own",
      )
        .message(
          {
            case: "$t",
            seat: "$user",
            toRole: host,
            messageKind: say,
            payload: { text: "And move it to Tuesday." },
          },
          {
            bind: { $m2: bindMessage(say, { case: "$t", index: 0 }) },
            expect: {
              debts: {
                $t: {
                  topic: [
                    { message: "$m1", shape: reply },
                    { message: "$m2", shape: reply },
                  ],
                  user: { shape: closing },
                },
              },
            },
          },
        )
        .answer(
          { case: "$t", seat: "$host", message: "$m1", payload: { text: "Budget added." } },
          {
            expect: {
              states: { $t: "open" },
              debts: { $t: { topic: { message: "$m2", shape: reply }, user: { shape: closing } } },
              views: { $user: { visibleCases: ["$t"] } },
              trail: {
                contains: [
                  {
                    kind: "message-acked",
                    case_id: "$t",
                    message: "$m1",
                    seat_id: "$host",
                    payload: { text: "Budget added." },
                  },
                ],
              },
            },
          },
        )
        .answer(
          { case: "$t", seat: "$host", message: "$m2", payload: { text: "Moved to Tuesday." } },
          {
            expect: {
              debts: { $t: { user: { shape: closing } } },
              seatDebts: { $host: [] },
              trail: {
                scope: "all",
                counts: [{ match: { kind: "message-acked", case_id: "$t" }, equals: 2 }],
              },
            },
          },
        )
        .answer(
          { case: "$t", seat: "$user", payload: { _tag: "Close" } },
          { expect: { states: { $t: "closed" }, phases: { $t: "closed" } } },
        )
        .build(),
      opened(
        "desk/silence-is-noticed",
        "a message left without a reply for a day is delivered again, and still owed",
      )
        .clock(
          { advanceMs: 25 * HOUR_MS },
          {
            expect: {
              debts: { $t: { topic: { message: "$m1", shape: reply }, user: { shape: closing } } },
              trail: {
                sequence: [
                  { kind: "clock-advanced" },
                  { kind: "ack-missed", message: "$m1", attempt: 1, action: "redeliver" },
                  { kind: "message-delivered", message: "$m1", seat_id: "$host", attempt: 2 },
                ],
              },
            },
          },
        )
        .answer(
          { case: "$t", seat: "$host", message: "$m1", payload: { text: "Sorry, budget added." } },
          {
            expect: {
              seatDebts: { $host: [] },
              trail: { contains: [{ kind: "message-acked", message: "$m1" }] },
            },
          },
        )
        .build(),
    ];
  },
});

export const { declare, call } = desk;
