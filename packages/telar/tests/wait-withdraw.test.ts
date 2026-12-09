import { describe, expect, it } from "vitest";
import { scenario } from "../src/scenario.js";
import {
  SpecCompileError,
  ack,
  answer,
  cancelChildren,
  cause,
  check,
  compile,
  contract,
  defineAction,
  defineClass,
  emit,
  fields,
  fromAnswer,
  guide,
  installation,
  literal,
  message,
  openChild,
  protocol,
  role,
  seat,
  set,
  step,
  t,
  type AnyRole,
  type Effect,
  type Guide,
  type NonEmpty,
} from "../src/spec.js";

const nonEmpty = t.string({ nonEmpty: true });
const lead = role("lead", { view: "all" });
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const workData = fields({
  title: nonEmpty,
  withdrawnBy: t.optional(nonEmpty),
});
const replyShape = contract("reply", { note: nonEmpty });
const noticePayload = contract("notice", { text: nonEmpty });
const noticeMsg = message("notice", {
  payload: noticePayload,
  template: (p) => guide`${p.text}`,
  ack: ack.none(),
});
const cleanupAction = defineAction({
  id: "demo/action/cleanup/1",
  input: contract("cleanup-in", { title: nonEmpty }),
  output: contract("cleanup-out", {}),
  run: () => ({}),
});
const ciGreen = check("ci.green", {
  input: contract("ci-in", { title: nonEmpty }),
});
const childProto = protocol("child", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({ title: nonEmpty }),
  steps: [step("finish", { from: "open", to: "done" })],
});

type WorkState = "open" | "review" | "done";

interface TestWithdraw {
  readonly roles: NonEmpty<AnyRole>;
  readonly states?: NonEmpty<WorkState>;
  readonly then?: readonly Effect[];
  readonly guide?: Guide;
}

function buildSpec(withdraw?: TestWithdraw) {
  const work = protocol("work", {
    states: ["open", "review", "done"],
    start: "open",
    final: ["done"],
    data: workData,
    children: [childProto],
    steps: [
      step("submit", {
        from: "open",
        to: "review",
        needs: [answer(worker, replyShape)],
      }),
      step("finish", {
        from: "review",
        to: "done",
        needs: [answer(lead, replyShape)],
      }),
    ],
    ...(withdraw !== undefined ? { withdraw } : {}),
  });
  return installation({
    name: "wait-withdraw-demo",
    roles: [lead, worker],
    classes: [ops],
    root: work,
    protocols: [work, childProto],
    checks: [ciGreen],
    messages: [noticeMsg],
    roster: { seating: {}, caps: {}, grants: {} },
  });
}

describe("protocol withdraw compilation", () => {
  it("compiles declared withdraw with roles, states, guide, and then effects", () => {
    const inst = buildSpec({
      roles: [lead],
      states: ["open", "review"],
      guide: guide`Use finish after review for ${workData.title}`,
      then: [
        set(workData.withdrawnBy, seat.id),
        emit(noticeMsg, { to: worker, payload: { text: cause.fact } }),
        cleanupAction({ title: workData.title }),
      ],
    });
    const compiled = compile(inst);
    expect(compiled.protocols["work"]?.withdraw).toEqual({
      roles: ["lead"],
      states: ["open", "review"],
      guide: "Use finish after review for {{title}}",
      then: [
        { kind: "record-data", mode: "set", targetField: "withdrawnBy", value: { $seat: "id" } },
        {
          kind: "emit-message",
          toRole: "worker",
          messageKind: "notice",
          payloadMap: { text: { $cause: "fact" } },
        },
        {
          kind: "call-action",
          action: "demo/action/cleanup/1",
          args: { title: { $field: "title" } },
        },
      ],
    });
  });

  it("omits withdraw when not declared", () => {
    const compiled = compile(buildSpec());
    expect(compiled.protocols["work"]?.withdraw).toBeUndefined();
  });

  it("rejects unknown, duplicate, or final roles and states", () => {
    const ghost = role("ghost", { view: "all" });
    expect(() => compile(buildSpec({ roles: [ghost], states: ["open"], then: [] }))).toThrow(
      /unknown role/,
    );
    expect(() => compile(buildSpec({ roles: [lead, lead], states: ["open"], then: [] }))).toThrow(
      /duplicate withdraw role/,
    );
    expect(() => compile(buildSpec({ roles: [lead], states: ["open", "open"], then: [] }))).toThrow(
      /duplicate withdraw state/,
    );
    expect(() => compile(buildSpec({ roles: [lead], states: ["done"], then: [] }))).toThrow(
      /cannot be final/,
    );
    const emptyRoles = buildSpec({ roles: [lead], states: ["open"], then: [] });
    const badProto = {
      ...emptyRoles.root,
      withdraw: { roles: [], states: ["open"], then: [] },
    };
    const badInst = Object.assign({}, emptyRoles, {
      root: badProto,
      protocols: [badProto, childProto],
    });
    expect(() => compile(badInst)).toThrow(SpecCompileError);
  });

  it("rejects disallowed effects and $answer references in withdraw.then", () => {
    expect(() =>
      compile(
        buildSpec({
          roles: [lead],
          states: ["open"],
          then: [openChild(childProto, { for: lead, data: { title: workData.title } })],
        }),
      ),
    ).toThrow(/does not allow open-child/);
    expect(() =>
      compile(
        buildSpec({
          roles: [lead],
          states: ["open"],
          then: [cancelChildren({ reason: "dup" })],
        }),
      ),
    ).toThrow(/does not allow cancel-children/);
    expect(() =>
      compile(
        buildSpec({
          roles: [lead],
          states: ["open"],
          then: [set(workData.withdrawnBy, fromAnswer("note"))],
        }),
      ),
    ).toThrow(/does not allow \$answer/);
    expect(() =>
      compile(
        buildSpec({
          roles: [lead],
          states: ["open"],
          then: [set(workData.withdrawnBy, literal("ok"))],
        }),
      ),
    ).not.toThrow();
  });
});

describe("scenario builder wait() and withdraw()", () => {
  it("emits wait and withdraw steps in telar.scenario/1 format", () => {
    const inst = buildSpec({
      roles: [lead],
      states: ["open"],
      then: [],
    });
    const work = inst.root;
    const built = scenario({
      id: "demo/wait-withdraw",
      title: "Wait and withdraw scenario steps",
      stories: ["story-1"],
      spec: inst,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$w1", { protocol: work, data: { title: "first" } })
      .open("$w2", { protocol: work, data: { title: "second" } })
      .bindSeat("$l1", { binding: "all", role: lead })
      .wait({
        case: "$w2",
        seat: "$l1",
        targets: [
          { kind: "case", case: "$w1" },
          { kind: "check", check: ciGreen, args: { title: "second" } },
        ],
        reason: "needs first and ci",
      })
      .withdraw({
        case: "$w2",
        seat: "$l1",
        reason: "no longer needed",
      })
      .build();

    expect(built.steps[3]?.input).toEqual({
      kind: "wait",
      case: "$w2",
      seat: "$l1",
      targets: [
        { kind: "case", case: "$w1" },
        { kind: "check", check: "ci.green", args: { title: "second" } },
      ],
      reason: "needs first and ci",
    });
    expect(built.steps[4]?.input).toEqual({
      kind: "withdraw",
      case: "$w2",
      seat: "$l1",
      reason: "no longer needed",
    });
  });
});
