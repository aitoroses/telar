import { contract, t, type Brand, type Infer, type StructContract, type TypeDef } from "../spec.js";

export const PROSE_VALIDATOR_ID = "telar.std/prose/1" as const;
export const BRIEF_VALIDATOR_ID = "telar.std/brief/2" as const;
export const ENGINEERING_TEXT_MAX = 2000 as const;

export const personText: TypeDef<Brand<string, "PersonText">> = t.string({
  nonEmpty: true,
  brand: "PersonText",
  validator: PROSE_VALIDATOR_ID,
  audience: "person",
});

export function engineeringText(
  maxLength: number = ENGINEERING_TEXT_MAX,
  description?: string,
): TypeDef<string> {
  return t.string({
    nonEmpty: true,
    maxLength,
    audience: "agent",
    ...(description !== undefined ? { description } : {}),
  });
}

export const optionId: TypeDef<Brand<string, "OptionId">> = t.string({
  nonEmpty: true,
  brand: "OptionId",
  audience: "agent",
  description: "Stable identifier for this option",
});

const briefText = (maxLength: number, description: string): TypeDef<string> =>
  t.string({ nonEmpty: true, maxLength, description, audience: "person" });

export const typedRef: StructContract<
  "typed-ref",
  {
    readonly kind: TypeDef<string>;
    readonly id: TypeDef<string>;
    readonly title: TypeDef<string>;
  }
> = contract("typed-ref", {
  kind: t.string({
    nonEmpty: true,
    audience: "agent",
    description: "Kind of referenced resource (for example, case, pr, project, repo)",
  }),
  id: t.string({
    nonEmpty: true,
    audience: "agent",
    description: "Identifier of the referenced resource within its kind",
  }),
  title: t.string({
    nonEmpty: true,
    audience: "person",
    description: "One-line human-readable title shown as the link label",
  }),
});

export type StdTypedRef = Infer<typeof typedRef>;

export const briefOption: StructContract<
  "brief-option",
  {
    readonly id: typeof optionId;
    readonly label: TypeDef<string>;
    readonly consequence: TypeDef<string>;
  }
> = contract("brief-option", {
  id: optionId,
  label: briefText(40, "The option, in a few words"),
  consequence: briefText(200, "What happens if this option is chosen"),
});

export type StdBriefOption = Infer<typeof briefOption>;

export const briefRecommendation: StructContract<
  "brief-recommendation",
  {
    readonly optionId: typeof optionId;
    readonly reason: TypeDef<string>;
  }
> = contract(
  "brief-recommendation",
  {
    optionId,
    reason: briefText(200, "Why this option"),
  },
  {
    description: "Recommended option id and why it wins",
    audience: "person",
  },
);

export type StdBriefRecommendation = Infer<typeof briefRecommendation>;

export const briefUrgency: TypeDef<"low" | "normal" | "blocking"> = t.enum(
  ["low", "normal", "blocking"],
  {
    description: "How urgently the reader must respond",
    audience: "person",
    examples: ["normal", "blocking"],
  },
);

export type StdBriefUrgency = Infer<typeof briefUrgency>;

export const stdBrief: StructContract<
  "std-brief",
  {
    readonly headline: TypeDef<string>;
    readonly context: TypeDef<string>;
    readonly ask: TypeDef<string>;
    readonly options: TypeDef<readonly [StdBriefOption, ...StdBriefOption[]]>;
    readonly recommendation: typeof briefRecommendation;
    readonly evidence: TypeDef<readonly StdTypedRef[]>;
    readonly urgency: typeof briefUrgency;
  }
> = contract(
  "std-brief",
  {
    headline: briefText(80, "What happened, in one line"),
    context: briefText(600, "Why it matters, with no id outside evidence"),
    ask: briefText(140, "What is needed from the reader"),
    options: t.array(briefOption, {
      nonEmpty: true,
      description: "Distinct choices with their consequences",
      audience: "person",
    }),
    recommendation: briefRecommendation,
    evidence: t.array(typedRef, {
      description: "Typed references backing this Brief",
      audience: "person",
    }),
    urgency: briefUrgency,
  },
  {
    validator: BRIEF_VALIDATOR_ID,
    description: "Structured Brief for a person",
  },
);

export type StdBrief = Infer<typeof stdBrief>;
