import { describe, expect, it } from "vitest";
import {
  ack,
  action,
  answer,
  anyOf,
  append,
  authorize,
  bound,
  check,
  childrenEndedIn,
  compile,
  contract,
  defineClass,
  emit,
  engine,
  fields,
  fromAnswer,
  guide,
  installation,
  message,
  protocol,
  protocolRef,
  role,
  set,
  step,
  t,
  type Infer,
} from "../src/spec.js";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const reviewer = role("reviewer", { view: "blind", seatLabels: { rung: ["cheap", "strong"] } });
const cls = defineClass("users-yes", { authorized: [user] });

const inputContract = contract("check-in", { repo: nonEmpty, head: nonEmpty });
const emptyContract = contract("empty", {});
const decision = contract(
  "decision",
  t.union({
    Approve: { note: nonEmpty },
    Reject: { reason: nonEmpty },
  }),
);
const alertPayload = contract("alert-payload", { summary: nonEmpty });
const alertMsg = message("alert", {
  payload: alertPayload,
  template: (p) => guide`Alert: ${p.summary}`,
  ack: ack.none(),
});
const ciGreen = check("ci.green", { input: inputContract });
const publish = action("repo.publish", {
  input: inputContract,
  output: emptyContract,
  class: cls,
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

describe("tsrs compile-time type safety", () => {
  it("infers static types from contracts and rejects invalid authoring at compile time", () => {
    const sample: Infer<typeof inputContract> = { repo: "telar", head: "abc" };
    expect(sample.repo).toBe("telar");

    const okStep = step("approve", {
      from: "open",
      to: "done",
      needs: [
        answer(reviewer, decision, {
          variants: ["Approve"],
          seatLabel: { key: "rung", values: ["cheap"] },
        }),
        authorize(cls),
        ciGreen({ repo: caseFields.repo, head: caseFields.head }),
        anyOf(answer(user, decision, ["Approve"]), answer(user, decision, ["Reject"])),
      ],
      then: [
        append(caseFields.notes, fromAnswer("note")),
        set(caseFields.count, 1),
        emit(alertMsg, { to: user, payload: { summary: caseFields.repo } }),
        publish({ repo: caseFields.repo, head: caseFields.head }),
      ],
      bound: bound({ max: 2, onLimit: user }),
      guide: guide`Approve ${caseFields.repo}`,
    });

    const p = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: caseFields,
      steps: [okStep],
    });
    const compiled = compile(
      installation({
        name: "type-check",
        governedBy: cls,
        roles: [user, reviewer],
        classes: [cls],
        root: p,
        protocols: [p],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.format).toBe("telar.spec/1");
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

      // 4. Non-final state in childrenEndedIn
      // @ts-expect-error "open" is not a final state of childProto
      childrenEndedIn(childProto, "open", { allowEmpty: false });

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
    };

    expect(typeof negativeCases).toBe("function");
    expect(childProto.name).toBe("child");
  });
});
