// Catalog 03. Several people (ADR 0005).
// Demands: seats as each person's credential; who sees which trail; a need owed by whoever the case's data names.
// Roles: person, one seat per person, each bound to its person's scope. No role has a runtime.
// Work: requests between people. Alice asks from her desk, the person her request names says yes or no.
// World: nothing beyond the engine.
// Trail: one trail for the installation. A seat sees its own desk, the requests it made, and each request
// it was asked with the asker's desk above it (lineage reads up), never a request made to someone else.
// Human interface: one seat per person, from which `telar show` lists only that person's debts.
// Measures: requests answered per person, and how long each waited.
// Gaps: none. The prototype's three (a seat per person, who sees which trail, a need whose owner comes from data) are closed.
import { scenario } from "telar/scenario";
import {
  answer,
  bound,
  childrenEnded,
  contract,
  defineClass,
  defineInstallation,
  fields,
  fromAnswer,
  installation,
  openChild,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const person = role("person", { view: "lineage" });
const everyone = defineClass("everyone", { authorized: [person] });

const deskMove = contract(
  "desk-move",
  t.union({ Ask: { to: nonEmpty, what: nonEmpty }, Leave: {} }),
);
const verdict = contract("verdict", t.union({ Yes: {}, No: {} }));

const requestData = fields({ from: nonEmpty, to: nonEmpty, what: nonEmpty });
const request = protocol("request", {
  states: ["asked", "granted", "refused"],
  start: "asked",
  final: ["granted", "refused"],
  data: requestData,
  steps: [
    step("grant", { from: "asked", to: "granted", needs: [answer(person, verdict, ["Yes"])] }),
    step("refuse", { from: "asked", to: "refused", needs: [answer(person, verdict, ["No"])] }),
  ],
});

const deskData = fields({ owner: nonEmpty });
const desk = protocol("desk", {
  states: ["open", "left"],
  start: "open",
  final: ["left"],
  data: deskData,
  children: [request],
  steps: [
    step("ask", {
      from: "open",
      to: "open",
      needs: [answer(person, deskMove, ["Ask"])],
      then: [
        openChild(request, {
          for: person,
          seatScopeFrom: "to",
          data: { from: deskData.owner, to: fromAnswer("to"), what: fromAnswer("what") },
        }),
      ],
      bound: bound({ max: 20, onLimit: person }),
    }),
    step("leave", {
      from: "open",
      to: "left",
      needs: [answer(person, deskMove, ["Leave"]), childrenEnded({ allowEmpty: true })],
      optional: true,
    }),
  ],
});

export const people = defineInstallation({
  name: "people",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: everyone,
      roles: [person],
      classes: [everyone],
      root: desk,
      protocols: [desk, request],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "people/the-data-names-who-owes",
      title: "a request is owed by the person its data names, and each seat sees only its own part",
      stories: ["catalog-03"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$aliceDesk", {
        protocol: desk,
        forRole: person,
        scope: "alice",
        data: { owner: "alice" },
      })
      .open("$bobDesk", { protocol: desk, forRole: person, scope: "bob", data: { owner: "bob" } })
      .open("$carolDesk", {
        protocol: desk,
        forRole: person,
        scope: "carol",
        data: { owner: "carol" },
      })
      .bindSeat("$alice", { binding: "field", role: person, field: "scope", value: "alice" })
      .bindSeat("$bob", { binding: "field", role: person, field: "scope", value: "bob" })
      .bindSeat("$carol", { binding: "field", role: person, field: "scope", value: "carol" })
      .answer(
        {
          case: "$aliceDesk",
          seat: "$alice",
          payload: { _tag: "Ask", to: "bob", what: "Review my deck by Friday." },
        },
        {
          bind: { $toBob: { kind: "case", protocol: request, parent: "$aliceDesk", scope: "bob" } },
          expect: {
            states: { $toBob: "asked" },
            data: { $toBob: { from: "alice", to: "bob", what: "Review my deck by Friday." } },
            seatDebts: {
              $bob: [
                { case: "$bobDesk", shape: deskMove },
                { case: "$toBob", shape: verdict },
              ],
              $carol: [{ case: "$carolDesk", shape: deskMove }],
            },
          },
        },
      )
      .answer(
        {
          case: "$aliceDesk",
          seat: "$alice",
          payload: { _tag: "Ask", to: "carol", what: "Lend me the projector." },
        },
        {
          bind: {
            $toCarol: { kind: "case", protocol: request, parent: "$aliceDesk", scope: "carol" },
          },
          expect: {
            seatDebts: {
              $bob: [
                { case: "$bobDesk", shape: deskMove },
                { case: "$toBob", shape: verdict },
              ],
              $carol: [
                { case: "$carolDesk", shape: deskMove },
                { case: "$toCarol", shape: verdict },
              ],
            },
            views: {
              $alice: {
                visibleCases: ["$aliceDesk", "$toBob", "$toCarol"],
                hiddenCases: ["$bobDesk", "$carolDesk"],
              },
              $bob: {
                visibleCases: ["$bobDesk", "$toBob", "$aliceDesk"],
                hiddenCases: ["$toCarol", "$carolDesk"],
              },
              $carol: {
                visibleCases: ["$carolDesk", "$toCarol", "$aliceDesk"],
                hiddenCases: ["$toBob", "$bobDesk"],
              },
            },
          },
        },
      )
      .answer(
        { case: "$toBob", seat: "$bob", payload: { _tag: "Yes" } },
        {
          expect: {
            states: { $toBob: "granted", $toCarol: "asked" },
            phases: { $toBob: "closed" },
          },
        },
      )
      .answer(
        { case: "$toCarol", seat: "$carol", payload: { _tag: "No" } },
        { expect: { states: { $toCarol: "refused" }, phases: { $toCarol: "closed" } } },
      )
      .build(),
    scenario({
      id: "people/a-seat-is-its-persons-credential",
      title: "no seat answers for another person, though all hold the same role",
      stories: ["catalog-03"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$aliceDesk", {
        protocol: desk,
        forRole: person,
        scope: "alice",
        data: { owner: "alice" },
      })
      .open("$bobDesk", { protocol: desk, forRole: person, scope: "bob", data: { owner: "bob" } })
      .bindSeat("$alice", { binding: "field", role: person, field: "scope", value: "alice" })
      .bindSeat("$bob", { binding: "field", role: person, field: "scope", value: "bob" })
      .answer(
        {
          case: "$bobDesk",
          seat: "$alice",
          payload: { _tag: "Ask", to: "alice", what: "Approve my leave." },
        },
        {
          expect: {
            result: { ok: false, code: "SEAT_NOT_ELIGIBLE" },
            states: { $bobDesk: "open" },
          },
        },
      )
      .answer(
        {
          case: "$aliceDesk",
          seat: "$alice",
          payload: { _tag: "Ask", to: "bob", what: "Review my deck by Friday." },
        },
        {
          bind: { $toBob: { kind: "case", protocol: request, parent: "$aliceDesk", scope: "bob" } },
        },
      )
      .answer(
        { case: "$toBob", seat: "$alice", payload: { _tag: "Yes" } },
        {
          expect: {
            result: { ok: false, code: "SEAT_NOT_ELIGIBLE" },
            states: { $toBob: "asked" },
            seatDebts: { $alice: [{ case: "$aliceDesk", shape: deskMove }] },
          },
        },
      )
      .answer(
        { case: "$toBob", seat: "$bob", payload: { _tag: "No" } },
        { expect: { states: { $toBob: "refused" }, phases: { $toBob: "closed" } } },
      )
      .answer(
        { case: "$aliceDesk", seat: "$alice", payload: { _tag: "Leave" } },
        { expect: { states: { $aliceDesk: "left" }, phases: { $aliceDesk: "closed" } } },
      )
      .build(),
  ],
});

export const { declare, call } = people;
