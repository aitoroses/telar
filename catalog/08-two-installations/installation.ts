// Catalog 08. Two installations (ADR 0005).
// Demands: one protocol for local, remote and inter-installation; another installation acts only through a seat.
// Roles: in the team's installation, its user, a teammate, and the asker: a local person or another
//   installation (guild), told apart only by the seat label `from`.
// Work: a request for help. The asker sends a question, the teammate answers, the reply goes back to that asker.
// World: guild's host holds a seat of role asker labelled `from: guild` on the team's trail and relays
//   messages between the two trails by hand.
// Trail: two trails, one per installation. This one holds the team's half: the question, the reply and
//   the delivery of the reply to guild's seat.
// Human interface: each installation's own `telar show` and `telar answer`.
// Measures: time from question to reply, spend on each side.
// Gaps: peerTrail, a test that must fail (a fact from the other installation's trail cannot enter as a world source).
import { bindMessage, scenario } from "telar/scenario";
import {
  type InstallationTest,
  ack,
  answer,
  check,
  childrenEnded,
  contract,
  defineClass,
  defineInstallation,
  emit,
  engine,
  fields,
  fromAnswer,
  guide,
  installation,
  message,
  protocol,
  received,
  role,
  set,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const teammate = role("teammate", { view: "all" });
const asker = role("asker", { view: "blind", seatLabels: { from: ["local", "guild"] } });
const usersYes = defineClass("users-yes", { authorized: [user] });

const question = message("question", {
  payload: contract("question-payload", { what: nonEmpty }),
  template: ({ what }) => guide`${what}`,
  ack: ack.none(),
});
const reply = message("reply", {
  payload: contract("reply-payload", { text: nonEmpty }),
  template: ({ text }) => guide`${text}`,
  ack: ack.none(),
});
const replyAnswer = contract("reply-answer", { text: nonEmpty });
const closeDesk = contract("close-desk", t.union({ Close: {} }));

const helpData = fields({ topic: nonEmpty, text: engine(t.optional(nonEmpty)) });
const help = protocol("help", {
  states: ["waiting", "asked", "answered"],
  start: "waiting",
  final: ["answered"],
  data: helpData,
  steps: [
    step("ask", { from: "waiting", to: "asked", needs: [received(question, { from: asker })] }),
    step("reply", {
      from: "asked",
      to: "answered",
      needs: [answer(teammate, replyAnswer)],
      then: [
        set(helpData.text, fromAnswer("text")),
        emit(reply, { to: asker, payload: { text: fromAnswer("text") } }),
      ],
    }),
  ],
});

const desk = protocol("desk", {
  states: ["open", "closed"],
  start: "open",
  final: ["closed"],
  data: fields({ team: nonEmpty }),
  children: [help],
  steps: [
    step("close", {
      from: "open",
      to: "closed",
      needs: [answer(user, closeDesk, ["Close"]), childrenEnded({ allowEmpty: true })],
      optional: true,
    }),
  ],
});

/**
 * Gap: another installation's trail as a source. A fact from the team's trail cannot enter guild's as
 * a world source event, so a host relays every reply between the two trails by hand. When telar
 * closes the gap, this test fails as "passed": move it into the team.
 */
function peerTrail(): InstallationTest {
  const replied = check("team.replied", { input: contract("replied-input", { topic: nonEmpty }) });
  const requestData = fields({ topic: nonEmpty });
  const request = protocol("request", {
    states: ["waiting", "answered", "dropped"],
    start: "waiting",
    final: ["answered", "dropped"],
    data: requestData,
    steps: [
      step("replied", {
        from: "waiting",
        to: "answered",
        needs: [replied({ topic: requestData.topic })],
      }),
      step("drop", {
        from: "waiting",
        to: "dropped",
        needs: [answer(user, contract("drop", t.union({ Drop: {} })))],
        optional: true,
      }),
    ],
  });
  const spec = installation({
    name: "guild",
    governedBy: usersYes,
    roles: [user],
    classes: [usersYes],
    root: request,
    protocols: [request],
    checks: [replied],
    roster: { seating: {}, caps: {}, grants: {} },
  });
  return {
    scenario: scenario({
      id: "guild/the-teams-reply-arrives-from-its-trail",
      title: "the team's reply, recorded in the team's trail, answers guild's request",
      stories: ["catalog-08"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$req", { protocol: request, data: { topic: "proxy" } })
      .worldEvent(
        { kind: "source", source: "team", name: "reply", payload: { topic: "proxy", text: "8443" } },
        { expect: { states: { $req: "answered" }, phases: { $req: "closed" } } },
      )
      .build(),
    failsWith: "[input.world-event(source)]: input kind world-event(source) is outside T5a",
  };
}

export const team = defineInstallation({
  name: "team",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user, teammate, asker],
      classes: [usersYes],
      root: desk,
      protocols: [desk, help],
      messages: [question, reply],
      roster: { seating: {}, bindings: { teammate: { by: "all" } }, caps: {}, grants: {} },
    }),
  test: () => [peerTrail()],
  pack: (_cfg, spec) => {
    const asked = (id: string, title: string) =>
      scenario({
        id,
        title,
        stories: ["catalog-08"],
        spec,
        world: { clockStart: "2026-01-01T00:00:00Z" },
      })
        .open("$desk", { protocol: desk, data: { team: "platform" } })
        .open("$local", { protocol: help, parent: "$desk", data: { topic: "proxy" } })
        .open("$remote", { protocol: help, parent: "$desk", data: { topic: "proxy" } })
        .bindSeat("$mate", { binding: "all", role: teammate })
        .bindSeat("$me", {
          binding: "case",
          role: asker,
          case: "$local",
          labels: { from: "local" },
        })
        .bindSeat(
          "$guild",
          { binding: "case", role: asker, case: "$remote", labels: { from: "guild" } },
          {
            expect: {
              views: { $guild: { visibleCases: ["$remote"], hiddenCases: ["$local"] } },
              trail: {
                contains: [
                  {
                    kind: "seat-bound",
                    seat_id: "$guild",
                    role: "asker",
                    labels: { from: "guild" },
                  },
                ],
              },
            },
          },
        );
    return [
      asked(
        "team/remote-and-local-share-one-protocol",
        "a question from guild and a local one run the same protocol, and each reply reaches only its asker",
      )
        .message(
          {
            case: "$remote",
            seat: "$guild",
            toRole: teammate,
            messageKind: question,
            payload: { what: "Which port does your proxy listen on?" },
          },
          {
            bind: { $q: bindMessage(question, { case: "$remote" }) },
            expect: {
              states: { $remote: "asked", $local: "waiting" },
              trail: { contains: [{ kind: "message-delivered", message: "$q", seat_id: "$mate" }] },
            },
          },
        )
        .message(
          {
            case: "$local",
            seat: "$me",
            toRole: teammate,
            messageKind: question,
            payload: { what: "Is the proxy up?" },
          },
          { expect: { states: { $local: "asked" } } },
        )
        .answer(
          { case: "$remote", seat: "$mate", payload: { text: "8443" } },
          {
            bind: { $r: bindMessage(reply, { case: "$remote" }) },
            expect: {
              states: { $remote: "answered", $local: "asked" },
              phases: { $remote: "closed" },
              data: { $remote: { topic: "proxy", text: "8443" } },
              trail: {
                contains: [{ kind: "message-delivered", message: "$r", seat_id: "$guild" }],
                absent: [{ kind: "message-delivered", message: "$r", seat_id: "$me" }],
              },
            },
          },
        )
        .answer(
          { case: "$local", seat: "$mate", payload: { text: "Yes." } },
          { expect: { states: { $local: "answered" }, data: { $local: { text: "Yes." } } } },
        )
        .build(),
      asked(
        "team/the-other-installation-acts-only-through-its-seat",
        "guild can neither answer for the teammate nor ask on a case its seat is not bound to",
      )
        .message(
          {
            case: "$local",
            seat: "$guild",
            toRole: teammate,
            messageKind: question,
            payload: { what: "Is the proxy up?" },
          },
          {
            expect: {
              result: { ok: false, code: "SEAT_NOT_ELIGIBLE" },
              states: { $local: "waiting" },
            },
          },
        )
        .message(
          {
            case: "$remote",
            seat: "$guild",
            toRole: teammate,
            messageKind: question,
            payload: { what: "Which port?" },
          },
          { expect: { states: { $remote: "asked" } } },
        )
        .answer(
          { case: "$remote", seat: "$guild", payload: { text: "443, surely" } },
          { expect: { result: { ok: false, code: "WRONG_ROLE" }, states: { $remote: "asked" } } },
        )
        .build(),
    ];
  },
});

export const { declare, call } = team;
