// Gap: a case the clock opens: no step fires on a date, and the calendar loop a ritual needs has no bound, so telar refuses it.
// expect: protocol contains a directed cycle without a bound
import { bindCase, scenario } from "telar/scenario";
import {
  answer,
  check,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  openChild,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const host = role("topic", { view: "lineage" });
const usersYes = defineClass("users-yes", { authorized: [user] });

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

export const rituals = defineInstallation({
  name: "rituals",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user, host],
      classes: [usersYes],
      root: calendar,
      protocols: [calendar, ritual],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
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
  ],
});

export const { declare, call } = rituals;
