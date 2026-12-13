import { describe, expect, it } from "vitest";
import {
  ack,
  answer,
  anyChildEndedIn,
  anyOf,
  append,
  authorize,
  bound,
  cancelChildren,
  caseRef,
  casesEnded,
  check,
  childrenEndedIn,
  compile,
  contract,
  currentCase,
  defineAction,
  defineClass,
  emit,
  engine,
  fields,
  fromAnswer,
  guide,
  installation,
  message,
  openChild,
  parentField,
  protocol,
  protocolRef,
  role,
  roleBrief,
  set,
  step,
  t,
  withGuide,
  type ArgInput,
  type CurrentCaseRef,
  type Infer,
  type InstallationInput,
} from "../src/spec.js";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", {
  view: "all",
  guide: guide`Decide with the full view.`,
  brief: ["you", "owes", "guide"],
});
const reviewer = role("reviewer", { view: "blind", seatLabels: { rung: ["cheap", "strong"] } });
const cls = defineClass("users-yes", {
  authorized: [user],
  guide: guide`Only user may approve.`,
});

const inputContract = contract(
  "check-in",
  { repo: nonEmpty, head: nonEmpty },
  { guide: (f) => guide`Check ${f.repo} at ${f.head}` },
);
const emptyContract = contract("empty", {});
const decision = contract(
  "decision",
  t.union(
    {
      Approve: t.struct({ note: nonEmpty }, { guide: (f) => guide`Explain ${f.note}` }),
      Reject: { reason: nonEmpty },
    },
    { guide: guide`Approve or reject cleanly.` },
  ),
);
const alertPayload = contract("alert-payload", { summary: nonEmpty });
const alertMsg = message("alert", {
  payload: alertPayload,
  template: (p) => guide`Alert: ${p.summary}`,
  ack: ack.none(),
});
const ciGreen = check("ci.green", {
  input: inputContract,
  guide: (i) => guide`CI must pass on ${i.head}`,
});
const publish = defineAction({
  id: "repo/action/publish/1",
  input: inputContract,
  output: emptyContract,
  class: cls,
  guide: (i) => guide`Publish ${i.repo}`,
  run: () => ({}),
});
const childProto = protocolRef("child", {
  states: ["open", "settled-yes", "settled-no"],
  final: ["settled-yes", "settled-no"],
});
const caseFields = fields({
  repo: nonEmpty,
  head: nonEmpty,
  notes: t.array(nonEmpty),
  count: engine(t.int({ min: 0 }), { default: 0 }),
});

const replacementPair = t.struct({ part: caseRef, by: caseRef });
const splitFields = fields({
  replaced: t.optional(t.array(replacementPair)),
  required: engine(t.array(replacementPair), { default: [] }),
});

const deskProto = protocol("desk", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: {
    team: nonEmpty,
    owner: t.string({ brand: "Owner" }),
    note: t.optional(nonEmpty),
    count: t.int(),
  },
  steps: [step("close", { from: "open", to: "done" })],
});
type DeskRoster = InstallationInput<typeof user | typeof reviewer, typeof deskProto>["roster"];
const bindingInstallation = (roster: DeskRoster) =>
  installation({
    name: "bindings",
    roles: [user, reviewer],
    classes: [cls],
    root: deskProto,
    protocols: [deskProto],
    roster,
  });
const acceptCurrentCaseRef = (ref: CurrentCaseRef): CurrentCaseRef => ref;
const acceptStringArg = (arg: ArgInput<string>): ArgInput<string> => arg;

describe("tsrs compile-time type safety", () => {
  it("infers static types from contracts and rejects invalid authoring at compile time", () => {
    const sample: Infer<typeof inputContract> = { repo: "telar", head: "abc" };
    expect(sample.repo).toBe("telar");

    const okStep = step("approve", {
      from: "open",
      to: "done",
      guide: guide`Approve ${caseFields.repo} at ${caseFields.head}`,
      needs: [
        answer(reviewer, decision, {
          variants: ["Approve"],
          seatLabel: { key: "rung", values: ["cheap"] },
          guide: guide`Seat must hold rung=cheap for ${caseFields.repo}`,
        }),
        authorize(cls, { guide: guide`Need users-yes class.` }),
        ciGreen(
          { repo: caseFields.repo, head: caseFields.head },
          { guide: (i) => guide`Wait for CI on ${i.head}` },
        ),
        withGuide(
          anyOf(answer(user, decision, ["Approve"]), answer(user, decision, ["Reject"])),
          guide`Pick Approve or Reject.`,
        ),
      ],
      then: [
        append(caseFields.notes, fromAnswer("note")),
        set(caseFields.count, 1),
        emit(alertMsg, { to: user, payload: { summary: caseFields.repo } }),
        publish({ repo: caseFields.repo, head: caseFields.head }),
      ],
      bound: bound({ max: 2, onLimit: user, guide: guide`Limit reached on ${caseFields.repo}` }),
    });

    const p = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: caseFields,
      guide: (d) => guide`Drive ${d.repo} to done`,
      brief: ["you", "owes", "guide", "summary"],
      roleBriefs: [roleBrief(reviewer, ["you", "owes", "file"])],
      steps: [okStep],
    });
    const compiled = compile(
      installation({
        name: "type-check",
        roles: [user, reviewer],
        classes: [cls],
        root: p,
        protocols: [p],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.format).toBe("telar.spec/1");
    expect(compiled.roles["user"]?.guide).toBe("Decide with the full view.");
    expect(compiled.roles["user"]?.brief).toEqual(["you", "owes", "guide"]);
    expect(compiled.classes["users-yes"]?.guide).toBe("Only user may approve.");
    expect(compiled.checks["ci.green"]?.guide).toBe("CI must pass on {{head}}");
    expect(compiled.actions["repo/action/publish/1"]?.guide).toBe("Publish {{repo}}");
    expect(compiled.schemas["check-in"]?.guide).toBe("Check {{repo}} at {{head}}");
    expect(compiled.schemas["decision"]?.guide).toBe("Approve or reject cleanly.");
    const work = compiled.protocols["work"];
    expect(work?.guide).toBe("Drive {{repo}} to done");
    expect(work?.brief).toEqual(["you", "owes", "guide", "summary"]);
    expect(work?.roleBriefs?.["reviewer"]).toEqual(["you", "owes", "file"]);
    expect(work?.steps[0]?.guide).toBe("Approve {{repo}} at {{head}}");
    expect(work?.steps[0]?.needs[0]?.guide).toBe("Seat must hold rung=cheap for {{repo}}");
    expect(work?.steps[0]?.needs[2]?.guide).toBe("Wait for CI on {{head}}");
    expect(work?.steps[0]?.needs[3]?.guide).toBe("Pick Approve or Reject.");
  });

  it("lowers a role's seat binding into the roster, and omits the key when none is declared", () => {
    const withBindings = compile(
      installation({
        name: "bindings",
        roles: [user, reviewer],
        classes: [cls],
        root: deskProto,
        protocols: [deskProto],
        roster: {
          seating: {},
          bindings: {
            user: { by: "field", field: "owner" },
            reviewer: { by: "ancestor", protocol: "desk" },
          },
          caps: {},
        },
      }),
    );
    expect(withBindings.roster.bindings).toEqual({
      user: { by: "field", field: "owner" },
      reviewer: { by: "ancestor", protocol: "desk" },
    });
    const withoutBindings = compile(
      installation({
        name: "bindings",
        roles: [user, reviewer],
        classes: [cls],
        root: deskProto,
        protocols: [deskProto],
        roster: { seating: {}, caps: {} },
      }),
    );
    expect(withoutBindings.roster).not.toHaveProperty("bindings");
  });

  it("holds negative compile-time checks (verified by tsrs --noEmit)", () => {
    const negativeCases = (): void => {
      // 1. Invalid start / final / step states
      protocol("bad-start", {
        states: ["open", "done"],
        // @ts-expect-error "missing" is not in states
        start: "missing",
        final: ["done"],
        data: caseFields,
        steps: [step("s", { from: "open", to: "done" })],
      });
      protocol("bad-final", {
        states: ["open", "done"],
        start: "open",
        // @ts-expect-error "nope" is not in states
        final: ["nope"],
        data: caseFields,
        steps: [step("s", { from: "open", to: "done" })],
      });
      protocol("bad-step", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data: caseFields,
        // @ts-expect-error "typo" is not in states
        steps: [step("s", { from: "open", to: "typo" })],
      });

      // 2. Invalid answer variant name
      // @ts-expect-error "Approvee" is not a variant of decision
      answer(user, decision, ["Approvee"]);

      // 3. Invalid seatLabel key or value on role
      // @ts-expect-error "medium" is not in reviewer.seatLabels.rung
      answer(reviewer, decision, { seatLabel: { key: "rung", values: ["medium"] } });
      // @ts-expect-error "tier" is not a declared seatLabel key on reviewer
      answer(reviewer, decision, { seatLabel: { key: "tier", values: ["cheap"] } });

      // 4. Non-final state in childrenEndedIn / anyChildEndedIn, and allowEmpty: true on anyChildEndedIn
      childrenEndedIn(childProto, ["settled-yes", "settled-no"], { allowEmpty: false });
      anyChildEndedIn(childProto, "settled-yes");
      anyChildEndedIn(childProto, ["settled-yes", "settled-no"], { allowEmpty: false });
      // @ts-expect-error "open" is not a final state of childProto
      childrenEndedIn(childProto, "open", { allowEmpty: false });
      // @ts-expect-error "open" is not a final state of childProto
      childrenEndedIn(childProto, ["settled-yes", "open"], { allowEmpty: false });
      // @ts-expect-error "open" is not a final state of childProto
      anyChildEndedIn(childProto, "open");
      // @ts-expect-error "open" is not a final state of childProto
      anyChildEndedIn(childProto, ["settled-yes", "open"], { allowEmpty: false });
      // @ts-expect-error allowEmpty cannot be true on anyChildEndedIn
      anyChildEndedIn(childProto, "settled-yes", { allowEmpty: true });

      // 5. Missing required check / action / emit arg
      // @ts-expect-error missing required arg "head"
      ciGreen({ repo: caseFields.repo });
      // @ts-expect-error missing required arg "head"
      publish({ repo: caseFields.repo });
      // @ts-expect-error missing required payload field "summary"
      emit(alertMsg, { to: user, payload: {} });

      // 6. Appending to a non-array field
      // @ts-expect-error caseFields.repo is string, not an array
      append(caseFields.repo, "x");

      // 7. Unknown field in message template callback
      message("bad-msg", {
        payload: alertPayload,
        // @ts-expect-error "unknownField" does not exist on alertPayload
        template: (p) => guide`${p.unknownField}`,
        ack: ack.none(),
      });

      // 8. anyOf with fewer than 2 needs
      // @ts-expect-error anyOf requires at least 2 needs
      anyOf(authorize(cls));

      // 9. Raw string instead of Role / AuthClass
      // @ts-expect-error role must be a Role object, not a string
      answer("user", decision);
      // @ts-expect-error class must be an AuthClass object, not a string
      authorize("users-yes");

      // 10. Guide hole naming a missing field fails tsrs at compile time
      protocol("bad-proto-guide", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data: caseFields,
        // @ts-expect-error "missing" does not exist on caseFields
        guide: (d) => guide`Work on ${d.missing}`,
        steps: [
          step("s", {
            from: "open",
            to: "done",
            // @ts-expect-error "missing" does not exist on caseFields
            guide: guide`Step on ${caseFields.missing}`,
          }),
        ],
      });
      check("bad.check", {
        input: inputContract,
        // @ts-expect-error "missing" does not exist on inputContract
        guide: (i) => guide`Check ${i.missing}`,
      });
      contract(
        "bad-contract",
        { note: nonEmpty },
        // @ts-expect-error "missing" does not exist on contract fields
        { guide: (f) => guide`Fill ${f.missing}` },
      );

      // 11. Invalid brief piece rejected at compile time
      // @ts-expect-error "bogus" is not in the closed BriefPiece set
      role("bad-brief-role", { view: "all", brief: ["you", "bogus"] });
      // @ts-expect-error "bogus" is not in the closed BriefPiece set
      roleBrief(user, ["you", "bogus"]);

      // 12. Raw string rejected for guide (must use guide`...` template)
      // @ts-expect-error raw string is not a Guide template
      role("raw-guide-role", { view: "all", guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      defineClass("raw-guide-class", { authorized: [user], guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      t.string({ nonEmpty: true, guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      contract("raw-guide-contract", { note: nonEmpty }, { guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      check("raw.guide", { input: inputContract, guide: "raw" });
      defineAction({
        id: "raw/action/raw/1",
        input: inputContract,
        output: emptyContract,
        // @ts-expect-error raw string is not a Guide template
        guide: "raw",
        run: () => ({}),
      });
      // @ts-expect-error raw string is not a Guide template
      bound({ max: 1, onLimit: user, guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      authorize(cls, { guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      answer(user, decision, { guide: "raw" });
      // @ts-expect-error raw string is not a Guide template
      withGuide(authorize(cls), "raw");
      protocol("raw-guide-proto", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data: caseFields,
        // @ts-expect-error raw string is not a Guide template
        guide: "raw",
        steps: [
          step("s", {
            from: "open",
            to: "done",
            // @ts-expect-error raw string is not a Guide template
            guide: "raw",
          }),
        ],
      });

      // 13. A role's seat binding names a declared role, protocol and required string field
      installation({
        name: "bad-bindings",
        roles: [user, reviewer],
        classes: [cls],
        root: deskProto,
        protocols: [deskProto],
        roster: {
          seating: {},
          caps: {},
          bindings: {
            // @ts-expect-error "ghost" is not a declared role
            ghost: { by: "case" },
          },
        },
      });
      // @ts-expect-error "team-of" is not a binding kind
      bindingInstallation({ seating: {}, caps: {}, bindings: { user: { by: "team-of" } } });
      // @ts-expect-error by "field" needs a field
      bindingInstallation({ seating: {}, caps: {}, bindings: { user: { by: "field" } } });
      installation({
        name: "bad-field",
        roles: [user, reviewer],
        classes: [cls],
        root: deskProto,
        protocols: [deskProto],
        roster: {
          seating: {},
          caps: {},
          // @ts-expect-error "repo" is not a field of any declared protocol
          bindings: { user: { by: "field", field: "repo" } },
        },
      });
      bindingInstallation({
        seating: {},
        caps: {},
        // @ts-expect-error "note" is optional
        bindings: { user: { by: "field", field: "note" } },
      });
      bindingInstallation({
        seating: {},
        caps: {},
        // @ts-expect-error "count" is not a string
        bindings: { user: { by: "field", field: "count" } },
      });
      bindingInstallation({
        seating: {},
        caps: {},
        // @ts-expect-error "work" is not a declared protocol
        bindings: { user: { by: "ancestor", protocol: "work" } },
      });
      bindingInstallation({
        seating: {},
        caps: {},
        // @ts-expect-error an ancestor binding takes no field
        bindings: { user: { by: "ancestor", protocol: "desk", field: "team" } },
      });
      // 14. casesEnded names a CaseRef[] data field
      // @ts-expect-error caseFields.repo is a string, not a CaseRef[]
      casesEnded({ field: caseFields.repo });
      // @ts-expect-error caseFields.notes is a string[], not a CaseRef[]
      casesEnded({ field: caseFields.notes });
      // @ts-expect-error a field name is a string, not a typed field
      casesEnded({ field: "after" });
      // 15. childrenEndedIn replacements names a {part, by} CaseRef pair field
      childrenEndedIn(childProto, "settled-yes", {
        allowEmpty: false,
        // @ts-expect-error caseFields.notes is a string[], not {part, by} CaseRef pairs
        replacements: caseFields.notes,
      });
      // @ts-expect-error a field name is a string, not a typed field
      childrenEndedIn(childProto, "settled-yes", { allowEmpty: false, replacements: "replaced" });
      // @ts-expect-error anyChildEndedIn takes no replacements
      anyChildEndedIn(childProto, "settled-yes", { replacements: splitFields.replaced });
    };

    expect(typeof negativeCases).toBe("function");
    expect(childProto.name).toBe("child");
  });

  it("lowers childrenEndedIn replacements on a CaseRef pair field to its field name", () => {
    const task = protocol("task", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({}),
      steps: [step("finish", { from: "open", to: "done" })],
    });
    const parent = protocol("split", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: splitFields,
      children: [task],
      steps: [
        step("go", {
          from: "open",
          to: "done",
          needs: [
            childrenEndedIn(task, "done", {
              allowEmpty: false,
              replacements: splitFields.replaced,
            }),
          ],
        }),
        step("go-many", {
          from: "open",
          to: "done",
          needs: [
            childrenEndedIn(task, ["done"], {
              allowEmpty: true,
              replacements: splitFields.required,
            }),
          ],
        }),
      ],
    });
    const compiled = compile(
      installation({
        name: "children-replacements",
        roles: [user],
        classes: [cls],
        root: parent,
        protocols: [parent, task],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    const steps = compiled.protocols["split"]?.steps;
    expect(steps?.[0]?.needs).toEqual([
      {
        kind: "children",
        protocol: "task",
        condition: "ended-in",
        state: "done",
        allowEmpty: false,
        replacements: "replaced",
      },
    ]);
    expect(steps?.[1]?.needs).toEqual([
      {
        kind: "children",
        protocol: "task",
        condition: "ended-in",
        states: ["done"],
        allowEmpty: true,
        replacements: "required",
      },
    ]);
  });

  it("lowers casesEnded on a CaseRef[] field to a cases-ended need", () => {
    const queued = fields({
      title: nonEmpty,
      after: t.optional(t.array(caseRef)),
      required: engine(t.array(caseRef), { default: [] }),
    });
    const p = protocol("queued", {
      states: ["queued", "ready"],
      start: "queued",
      final: ["ready"],
      data: queued,
      steps: [
        step("release", {
          from: "queued",
          to: "ready",
          needs: [casesEnded({ field: queued.after })],
        }),
        step("release-all", {
          from: "queued",
          to: "ready",
          needs: [casesEnded({ field: queued.required, guide: guide`Wait for ${queued.title}` })],
        }),
      ],
    });
    const compiled = compile(
      installation({
        name: "cases-ended",
        roles: [user],
        classes: [cls],
        root: p,
        protocols: [p],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    const steps = compiled.protocols["queued"]?.steps;
    expect(steps?.[0]?.needs).toEqual([{ kind: "cases-ended", field: "after" }]);
    expect(steps?.[1]?.needs).toEqual([
      { kind: "cases-ended", field: "required", guide: "Wait for {{title}}" },
    ]);
    expect(compiled.schemas).toBeDefined();
  });

  it("lowers parentField to a parent need naming both fields and the op", () => {
    const work = fields({ ask: nonEmpty });
    const consultData = fields({ ask: nonEmpty });
    const consult = protocol("consult", {
      states: ["asked", "withdrawn"],
      start: "asked",
      final: ["withdrawn"],
      data: consultData,
      steps: [
        step("withdrawn-by-asker", {
          from: "asked",
          to: "withdrawn",
          needs: [
            parentField({
              parentField: work.ask,
              op: "ne",
              childField: consultData.ask,
              guide: guide`The asker withdrew ${consultData.ask}`,
            }),
          ],
        }),
      ],
    });
    const p = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: work,
      children: [consult],
      steps: [
        step("finish", { from: "open", to: "done", needs: [answer(user, contract("done", {}))] }),
      ],
    });
    const compiled = compile(
      installation({
        name: "parent-field",
        roles: [user],
        classes: [cls],
        root: p,
        protocols: [p, consult],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.protocols["consult"]?.steps[0]?.needs).toEqual([
      {
        kind: "parent",
        parentField: "ask",
        op: "ne",
        childField: "ask",
        guide: "The asker withdrew {{ask}}",
      },
    ]);
  });

  it("lowers cancelChildren to a cancel-children effect with lifted reason", () => {
    const work = fields({ title: nonEmpty });
    const withdrawShape = contract("withdraw-shape", { reason: nonEmpty });
    const p = protocol("work", {
      states: ["open", "withdrawn", "abandoned"],
      start: "open",
      final: ["withdrawn", "abandoned"],
      data: work,
      steps: [
        step("withdraw", {
          from: "open",
          to: "withdrawn",
          needs: [answer(user, withdrawShape)],
          then: [cancelChildren({ reason: fromAnswer("reason") })],
        }),
        step("abandon", {
          from: "open",
          to: "abandoned",
          then: [cancelChildren({ reason: "parent-abandoned" })],
        }),
      ],
    });
    const compiled = compile(
      installation({
        name: "cancel-children-test",
        roles: [user],
        classes: [cls],
        root: p,
        protocols: [p],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.protocols["work"]?.steps[0]?.then).toEqual([
      { kind: "cancel-children", reason: { $answer: "reason" } },
    ]);
    expect(compiled.protocols["work"]?.steps[1]?.then).toEqual([
      { kind: "cancel-children", reason: { $literal: "parent-abandoned" } },
    ]);
  });

  it("lowers currentCase.id to {$case: 'id'} across effects and checks", () => {
    const idArg = contract("id-arg", { id: nonEmpty });
    const echo = defineAction({
      id: "acme/action/echo/1",
      input: idArg,
      output: idArg,
      run: ({ id }) => ({ id }),
    });
    const ready = check("world.ready", { input: idArg });
    const ping = message("ping", {
      payload: idArg,
      template: (p) => guide`case=${p.id}`,
      ack: ack.none(),
    });
    const kidData = fields({ parent: nonEmpty });
    const kid = protocol("kid", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: kidData,
      steps: [step("done", { from: "open", to: "done" })],
    });
    const workData = fields({
      origin: t.optional(nonEmpty),
      log: t.array(nonEmpty),
      linked: t.optional(caseRef),
    });
    const work = protocol("work", {
      states: ["open", "spawned", "done"],
      start: "open",
      final: ["done"],
      data: workData,
      children: [kid],
      steps: [
        step("spawn", {
          from: "open",
          to: "spawned",
          then: [
            openChild(kid, { for: user, data: { parent: currentCase.id } }),
            set(workData.origin, currentCase.id),
            append(workData.log, currentCase.id),
            echo({ id: currentCase.id }),
            emit(ping, { to: user, payload: { id: currentCase.id } }),
          ],
        }),
        step("gate", {
          from: "spawned",
          to: "done",
          needs: [ready({ id: currentCase.id })],
          then: [cancelChildren({ reason: currentCase.id })],
        }),
      ],
    });
    const ref: CurrentCaseRef = currentCase.id;
    expect(Object.isFrozen(currentCase)).toBe(true);
    expect(Object.isFrozen(ref)).toBe(true);
    expect({ kind: ref.kind, part: ref.part }).toEqual({ kind: "case-ref", part: "id" });

    const compiled = compile(
      installation({
        name: "current-case-test",
        roles: [user],
        classes: [cls],
        checks: [ready],
        messages: [ping],
        root: work,
        protocols: [work, kid],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.protocols["work"]?.steps[0]?.then).toEqual([
      {
        kind: "open-child",
        protocol: "kid",
        forRole: "user",
        dataMap: { parent: { $case: "id" } },
      },
      { kind: "record-data", mode: "set", targetField: "origin", value: { $case: "id" } },
      { kind: "record-data", mode: "append", targetField: "log", value: { $case: "id" } },
      { kind: "call-action", action: "acme/action/echo/1", args: { id: { $case: "id" } } },
      {
        kind: "emit-message",
        messageKind: "ping",
        toRole: "user",
        payloadMap: { id: { $case: "id" } },
      },
    ]);
    expect(compiled.protocols["work"]?.steps[1]?.needs).toEqual([
      { kind: "check", check: "world.ready", args: { id: { $case: "id" } } },
    ]);
    expect(compiled.protocols["work"]?.steps[1]?.then).toEqual([
      { kind: "cancel-children", reason: { $case: "id" } },
    ]);
  });

  it("keeps plain JSON shaped like CurrentCaseRef as a $literal while lowering currentCase.id to $case", () => {
    // @ts-expect-error unbranded lookalike must not satisfy CurrentCaseRef
    acceptCurrentCaseRef({ kind: "case-ref", part: "id" });
    // @ts-expect-error unbranded lookalike must not satisfy ArgInput<string>
    acceptStringArg({ kind: "case-ref", part: "id" });

    const structInput = contract("struct-check-in", {
      payload: t.struct({ kind: nonEmpty, part: nonEmpty }),
      caseId: nonEmpty,
    });
    const inspect = check("world.inspect", { input: structInput });
    inspect({
      payload: { kind: "case-ref", part: "id" },
      // @ts-expect-error unbranded lookalike must not pass as a string check argument
      caseId: { kind: "case-ref", part: "id" },
    });
    const p = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty }),
      steps: [
        step("finish", {
          from: "open",
          to: "done",
          needs: [
            inspect({
              payload: { kind: "case-ref", part: "id" },
              caseId: currentCase.id,
            }),
          ],
        }),
      ],
    });
    const compiled = compile(
      installation({
        name: "plain-json-case-ref",
        roles: [user],
        classes: [cls],
        checks: [inspect],
        root: p,
        protocols: [p],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.protocols["work"]?.steps[0]?.needs).toEqual([
      {
        kind: "check",
        check: "world.inspect",
        args: {
          payload: { $literal: { kind: "case-ref", part: "id" } },
          caseId: { $case: "id" },
        },
      },
    ]);
  });
});
