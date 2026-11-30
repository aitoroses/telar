import {
  answer,
  contract,
  engine,
  fields,
  fromAnswer,
  msg,
  openOnMiss,
  protocol,
  redeliver,
  set,
  step,
  t,
  type AnyContract,
  type AnyRole,
  type Contract,
  type MissActionDef,
  type NonEmpty,
  type Protocol,
  type ProtocolTarget,
  type TaggedStructType,
  type TypeDef,
} from "../spec.js";
import { ENGINEERING_TEXT_MAX, engineeringText } from "./brief.js";

export const HOUR_MS = 3_600_000 as const;

export function defaultMissPolicy(
  missedAckTarget: ProtocolTarget,
  responsible: AnyRole,
): readonly [MissActionDef, MissActionDef] {
  return Object.freeze([
    redeliver(),
    openOnMiss(missedAckTarget, {
      for: responsible,
      data: {
        message: msg.id,
        messageKind: msg.kind,
        toRole: msg.toRole,
      },
    }),
  ]);
}

export const missedAckAnswer: Contract<
  "missed-ack-answer",
  TaggedStructType<"Handled", { readonly note: TypeDef<string> }>,
  { readonly _tag: "Handled"; readonly note: string },
  "Handled"
> = contract(
  "missed-ack-answer",
  t.tagged("Handled", {
    note: engineeringText(ENGINEERING_TEXT_MAX, "How the missed acknowledgement was handled"),
  }),
);

export function missedAckProtocol(def: {
  readonly name?: string | undefined;
  readonly responsible: AnyRole | NonEmpty<AnyRole>;
  readonly answerShape?: AnyContract | undefined;
}): Protocol<string, "open" | "handling" | "closed", "closed"> {
  const nonEmpty = t.string({ nonEmpty: true });
  const data = fields({
    message: nonEmpty,
    messageKind: nonEmpty,
    toRole: nonEmpty,
    note: engine(t.optional(engineeringText())),
  });
  return protocol(def.name ?? "missed-ack", {
    states: ["open", "handling", "closed"],
    start: "open",
    final: ["closed"],
    data,
    steps: [
      step("start", { from: "open", to: "handling" }),
      step("handle", {
        from: "handling",
        to: "closed",
        needs: [answer(def.responsible, def.answerShape ?? missedAckAnswer)],
        then: [set(data.note, fromAnswer("note"))],
      }),
    ],
  });
}
