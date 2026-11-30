import { check, contract, t, type Check, type StructContract, type TypeDef } from "../spec.js";

export const COMPARE_EVALUATOR_ID = "telar.std/compare/1" as const;

export type OrderCompareOp = "eq" | "ne" | "lt" | "le" | "gt" | "ge";
export type EqCompareOp = "eq" | "ne";

export const compareNumberArgs: StructContract<
  "compare-number-args",
  {
    readonly left: TypeDef<number>;
    readonly op: TypeDef<OrderCompareOp>;
    readonly right: TypeDef<number>;
  }
> = contract("compare-number-args", {
  left: t.int({ min: 0 }),
  op: t.enum(["eq", "ne", "lt", "le", "gt", "ge"]),
  right: t.int({ min: 0 }),
});

export const compareBoolArgs: StructContract<
  "compare-bool-args",
  {
    readonly left: TypeDef<boolean>;
    readonly op: TypeDef<EqCompareOp>;
    readonly right: TypeDef<boolean>;
  }
> = contract("compare-bool-args", {
  left: t.boolean(),
  op: t.enum(["eq", "ne"]),
  right: t.boolean(),
});

export const compareStringArgs: StructContract<
  "compare-string-args",
  {
    readonly left: TypeDef<string>;
    readonly op: TypeDef<EqCompareOp>;
    readonly right: TypeDef<string>;
  }
> = contract("compare-string-args", {
  left: t.string({ nonEmpty: true }),
  op: t.enum(["eq", "ne"]),
  right: t.string({ nonEmpty: true }),
});

export interface StdCompareChecks<NS extends string = "telar"> {
  readonly number: Check<`${NS}.compare-number`, typeof compareNumberArgs>;
  readonly bool: Check<`${NS}.compare-bool`, typeof compareBoolArgs>;
  readonly string: Check<`${NS}.compare-string`, typeof compareStringArgs>;
}

export function stdCompareChecks(): StdCompareChecks;
export function stdCompareChecks<const NS extends string>(namespace: NS): StdCompareChecks<NS>;
export function stdCompareChecks(namespace: string = "telar"): StdCompareChecks<string> {
  return Object.freeze({
    number: check(`${namespace}.compare-number`, {
      input: compareNumberArgs,
      evaluator: COMPARE_EVALUATOR_ID,
    }),
    bool: check(`${namespace}.compare-bool`, {
      input: compareBoolArgs,
      evaluator: COMPARE_EVALUATOR_ID,
    }),
    string: check(`${namespace}.compare-string`, {
      input: compareStringArgs,
      evaluator: COMPARE_EVALUATOR_ID,
    }),
  });
}

export const compareNumber: Check<"telar.compare-number", typeof compareNumberArgs> = check(
  "telar.compare-number",
  { input: compareNumberArgs, evaluator: COMPARE_EVALUATOR_ID },
);

export const compareBool: Check<"telar.compare-bool", typeof compareBoolArgs> = check(
  "telar.compare-bool",
  { input: compareBoolArgs, evaluator: COMPARE_EVALUATOR_ID },
);

export const compareString: Check<"telar.compare-string", typeof compareStringArgs> = check(
  "telar.compare-string",
  { input: compareStringArgs, evaluator: COMPARE_EVALUATOR_ID },
);
