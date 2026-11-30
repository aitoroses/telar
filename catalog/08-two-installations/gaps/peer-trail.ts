// Gap: another installation's trail as a source: a fact from the team's trail cannot enter guild's as a world source event, so a host relays every reply between the two trails by hand.
// expect: input kind world-event(source) is outside T5a
import { scenario } from "telar/scenario";
import {
  answer,
  check,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user] });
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

export const guild = defineInstallation({
  name: "guild",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user],
      classes: [usersYes],
      root: request,
      protocols: [request],
      checks: [replied],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "guild/the-teams-reply-arrives-from-its-trail",
      title: "the team's reply, recorded in the team's trail, answers guild's request",
      stories: ["catalog-08"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$req", { protocol: request, data: { topic: "proxy" } })
      .worldEvent(
        {
          kind: "source",
          source: "team",
          name: "reply",
          payload: { topic: "proxy", text: "8443" },
        },
        { expect: { states: { $req: "answered" }, phases: { $req: "closed" } } },
      )
      .build(),
  ],
});

export const { declare, call } = guild;
