import {
  answer,
  childrenEnded,
  contract,
  fields,
  protocol,
  step,
  t,
  type AnyContract,
  type AnyRole,
  type NonEmpty,
  type Protocol,
  type ProtocolTarget,
} from "../spec.js";

export function planProtocol<const Name extends string>(def: {
  readonly name: Name;
  readonly planner: AnyRole | NonEmpty<AnyRole>;
  readonly itemProtocol: ProtocolTarget;
  readonly approveShape?: AnyContract | undefined;
}): Protocol<Name, "planning" | "running" | "done", "done"> {
  const nonEmpty = t.string({ nonEmpty: true });
  const approve =
    def.approveShape ?? contract(`${def.name}-approve`, t.tagged("Approve", { summary: nonEmpty }));
  const planData = fields({
    title: nonEmpty,
    doneWhen: nonEmpty,
  });
  return protocol(def.name, {
    states: ["planning", "running", "done"],
    start: "planning",
    final: ["done"],
    data: planData,
    children: [def.itemProtocol],
    steps: [
      step("approve", {
        from: "planning",
        to: "running",
        needs: [answer(def.planner, approve)],
      }),
      step("finish", {
        from: "running",
        to: "done",
        needs: [childrenEnded({ protocol: def.itemProtocol, allowEmpty: false })],
      }),
    ],
  });
}
