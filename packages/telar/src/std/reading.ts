import {
  contract,
  protocol,
  roleView,
  set,
  step,
  t,
  type AnyContract,
  type AnyRole,
  type AnyStep,
  type Check,
  type Contract,
  type FieldRef,
  type FieldSchemaMap,
  type Need,
  type NonEmpty,
  type Protocol,
  type ProtocolDataInput,
  type RoleViewOverride,
  type UnionType,
} from "../spec.js";
import { compareString, type compareStringArgs } from "./compare.js";

export function verdictContract<const Name extends string, const V extends string>(
  name: Name,
  verdicts: NonEmpty<V>,
  fieldsPerVerdict?: FieldSchemaMap,
): Contract<Name, UnionType<Readonly<Record<V, FieldSchemaMap>>>, unknown, V>;
export function verdictContract(
  name: string,
  verdicts: NonEmpty<string>,
  fieldsPerVerdict: FieldSchemaMap = {},
): AnyContract {
  const variants: Record<string, FieldSchemaMap> = {};
  for (const v of verdicts) {
    variants[v] = fieldsPerVerdict;
  }
  return contract(name, t.union(variants));
}

export interface BlindReaderSpec<V extends string = string> {
  readonly role: AnyRole;
  readonly answerShape: AnyContract;
  readonly recordFields?: readonly FieldRef[] | undefined;
  readonly verdictToState: Readonly<Record<V, string>>;
}

function verdictAnswerNeed(targetRole: AnyRole, shape: AnyContract, variant: string): Need {
  const roles: NonEmpty<AnyRole> = Object.freeze([targetRole]);
  const variants: NonEmpty<string> = Object.freeze([variant]);
  return Object.freeze({
    kind: "answer-need",
    roles,
    shape,
    variants,
  });
}

export function readingProtocol<const Name extends string, const F extends string>(def: {
  readonly name: Name;
  readonly data: ProtocolDataInput;
  readonly finalStates: NonEmpty<F>;
  readonly readerField?: FieldRef<string, string> | undefined;
  readonly readers: NonEmpty<BlindReaderSpec>;
  readonly compareStringCheck?: Check<string, typeof compareStringArgs> | undefined;
}): Protocol<Name, string, F> {
  const cmpStr = def.compareStringCheck ?? compareString;
  const roleViews: RoleViewOverride[] = def.readers.map((r) => roleView(r.role, "blind"));
  const stepsList: AnyStep[] = [];

  if (def.readers.length === 1 && def.readerField === undefined) {
    const reader = def.readers[0];
    for (const [variant, targetState] of Object.entries(reader.verdictToState)) {
      const effects = (reader.recordFields ?? []).map((f) =>
        set(f, { kind: "answer-ref", name: f.name }),
      );
      stepsList.push(
        step(`${reader.role.name}-${targetState}`, {
          from: "reading",
          to: targetState,
          needs: [verdictAnswerNeed(reader.role, reader.answerShape, variant)],
          then: effects,
        }),
      );
    }
    const [step0, ...stepRest] = stepsList;
    if (step0 === undefined) {
      throw new Error(`readingProtocol(${def.name}) requires at least one verdict`);
    }
    const states: readonly [string, string, ...string[]] = ["reading", ...def.finalStates];
    return protocol(def.name, {
      states,
      start: "reading",
      final: def.finalStates,
      data: def.data,
      roleViews,
      steps: [step0, ...stepRest],
    });
  }

  if (def.readerField === undefined) {
    throw new Error(`readingProtocol(${def.name}) with multiple readers requires readerField`);
  }

  const readerStates: string[] = [];
  for (const reader of def.readers) {
    const readingState = `reading-${reader.role.name}`;
    readerStates.push(readingState);
    stepsList.push(
      step(`assign-${reader.role.name}`, {
        from: "opening",
        to: readingState,
        needs: [cmpStr({ left: def.readerField, op: "eq", right: reader.role.name })],
      }),
    );
    for (const [variant, targetState] of Object.entries(reader.verdictToState)) {
      const effects = (reader.recordFields ?? []).map((f) =>
        set(f, { kind: "answer-ref", name: f.name }),
      );
      stepsList.push(
        step(`${reader.role.name}-${targetState}`, {
          from: readingState,
          to: targetState,
          needs: [verdictAnswerNeed(reader.role, reader.answerShape, variant)],
          then: effects,
        }),
      );
    }
  }

  const [step0, ...stepRest] = stepsList;
  if (step0 === undefined) {
    throw new Error(`readingProtocol(${def.name}) requires at least one step`);
  }
  const states: readonly [string, string, ...string[]] = [
    "opening",
    ...def.finalStates,
    ...readerStates,
  ];
  return protocol(def.name, {
    states,
    start: "opening",
    final: def.finalStates,
    data: def.data,
    roleViews,
    steps: [step0, ...stepRest],
  });
}
