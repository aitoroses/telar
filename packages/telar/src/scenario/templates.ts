import type { NonEmpty } from "../spec.js";
import { scenario } from "./builder.js";
import type { CheckInput, ProtocolInput, SpecInput, TelarScenarioV1 } from "./types.js";

type Rec = Readonly<Record<string, unknown>>;

export interface CheckGateStep {
  readonly check: CheckInput;
  readonly args: Rec;
  readonly nextState: string;
  readonly advanceMs?: number | undefined;
}

export interface CheckGateTemplateParams {
  readonly id: string;
  readonly title: string;
  readonly spec: SpecInput;
  readonly protocol: ProtocolInput;
  readonly openData: Rec;
  readonly startState: string;
  readonly checks: NonEmpty<CheckGateStep>;
  readonly clockStart?: string | undefined;
  readonly stories?: NonEmpty<string> | undefined;
}

export function checkGateHappyPath(params: CheckGateTemplateParams): TelarScenarioV1 {
  let b = scenario({
    id: params.id,
    title: params.title,
    spec: params.spec,
    ...(params.stories !== undefined ? { stories: params.stories } : {}),
    world: { clockStart: params.clockStart ?? "2026-01-01T00:00:00Z" },
  }).open(
    "$c1",
    { protocol: params.protocol, data: params.openData },
    {
      expect: {
        result: { ok: true },
        states: { $c1: params.startState },
        phases: { $c1: "open" },
        data: { $c1: params.openData },
      },
    },
  );

  for (const [index, step] of params.checks.entries()) {
    if (step.advanceMs !== undefined) {
      b = b.clock({ advanceMs: step.advanceMs });
    }
    const isFinal = index === params.checks.length - 1;
    b = b.worldEvent(
      { kind: "check", check: step.check, args: step.args, ok: true },
      {
        expect: {
          states: { $c1: step.nextState },
          ...(isFinal ? { phases: { $c1: "closed" as const }, world: { awaitedChecks: [] } } : {}),
        },
      },
    );
  }
  return b.build();
}

export interface RefusalTemplateParams {
  readonly id: string;
  readonly title: string;
  readonly spec: SpecInput;
  readonly protocol: ProtocolInput;
  readonly invalidData: Rec;
  readonly expectedCode: string;
  readonly reasonContains?: string | undefined;
  readonly validData: Rec;
  readonly startState: string;
  readonly stories?: NonEmpty<string> | undefined;
}

export function refusalPreservesState(params: RefusalTemplateParams): TelarScenarioV1 {
  return scenario({
    id: params.id,
    title: params.title,
    spec: params.spec,
    ...(params.stories !== undefined ? { stories: params.stories } : {}),
  })
    .openUnbound(
      { protocol: params.protocol, data: params.invalidData },
      {
        expect: {
          result: {
            ok: false,
            code: params.expectedCode,
            ...(params.reasonContains !== undefined
              ? { reasonContains: params.reasonContains }
              : {}),
          },
          trail: { absent: [{ kind: "case-opened" }] },
        },
      },
    )
    .open(
      "$c1",
      { protocol: params.protocol, data: params.validData },
      {
        expect: {
          result: { ok: true },
          states: { $c1: params.startState },
          phases: { $c1: "open" },
        },
      },
    )
    .cancel(
      { case: "$c1", reason: "template refusal cleanup" },
      {
        expect: {
          result: { ok: true },
          phases: { $c1: "cancelled" },
        },
      },
    )
    .build();
}
