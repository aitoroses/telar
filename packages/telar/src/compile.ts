import { isValidEvaluatorId } from "./evaluator.js";
import { isValidUpcasterId } from "./upcaster.js";
import type {
  AckDef,
  AnyAction,
  AnyAuthClass,
  AnyCheck,
  AnyMessageKind,
  AnyRole,
  BoundSpecInput,
  DisplaySectionInput,
  MissActionDef,
  MissArgInput,
  RoleBriefMap,
  SectionArgInput,
} from "./pieces.js";
import { isValidActionId } from "./pieces.js";
import type {
  AnyProtocol,
  BindingFieldOf,
  Effect,
  Need,
  ProtocolDataInput,
  ProtocolDisplay,
  ProtocolWithdraw,
} from "./protocol.js";
import type {
  AnyContract,
  AnyFieldSchemaEntry,
  AnyStructType,
  AnyTypeDef,
  FieldSchemaMap,
} from "./schema.js";
import type {
  ActionDecl,
  ArgValue,
  BoundDecl,
  BriefPiece,
  CheckDecl,
  CheckObserveDecl,
  ClassDecl,
  DisplayDecl,
  DisplaySectionDecl,
  EffectDecl,
  EngineManagedFieldPolicy,
  EvidenceDelegationDecl,
  FilesGrantDecl,
  GitGrantDecl,
  GranteeGrantsDecl,
  HooksDecl,
  HttpMethod,
  JsonObject,
  JsonValue,
  MessageDecl,
  MissActionDecl,
  MissArgDecl,
  NeedDecl,
  NetworkGrantDecl,
  NonEmpty,
  ProcessGrantDecl,
  ProtocolDecl,
  RootGrantDecl,
  Rec,
  RoleBindingDecl,
  RoleBriefMapDecl,
  RoleDecl,
  RoleProtocolBriefDecl,
  RosterDecl,
  SeatBindingDecl,
  SectionArgDecl,
  SpecAckDecl,
  StepBoundDecl,
  StepDecl,
  StructFieldDecl,
  TelarSpecV1,
  TypeSchema,
  ViewPolicyDecl,
  WithdrawDecl,
} from "./types.js";
import {
  assertJsonValue,
  isArgRef,
  liftArg,
  readFieldTableMeta,
  type ProtocolFieldMap,
} from "./values.js";

const ID_RE = /^[a-z][a-z0-9-]*$/;
const NS_ID_RE = /^[a-z][a-z0-9-]*\.[a-z][a-z0-9-]*$/;
const NS_OR_ID_RE = /^[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)?$/;
const VALIDATOR_RE = /^[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)*\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/;
const OBSERVER_RE = /^[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)*\/(?:[a-z][a-z0-9-]*\/)+[1-9][0-9]*$/;
const LOGIC_PREFIXES = new Set(["#", "/", "^", "!", ">", "&"]);
const THEN = "then" as const;

function exhaustive(value: never): never {
  throw new Error(`Unexpected variant: ${String(value)}`);
}

export class SpecCompileError extends Error {
  override readonly name: string = "SpecCompileError";
  readonly path: string;

  constructor(path: string, message: string) {
    super(path.length > 0 ? `${path}: ${message}` : message);
    this.path = path;
  }
}

export interface RosterInput<
  Role extends string = string,
  Field extends string = string,
  Protocol extends string = string,
> {
  readonly seating: Rec<SeatBindingDecl>;
  readonly bindings?: { readonly [R in Role]?: RoleBindingDecl<Field, Protocol> } | undefined;
  readonly caps: Rec<number>;
  readonly spendCapUsd?: number | undefined;
  readonly grants?: Rec<GranteeGrantsDecl> | undefined;
  readonly slots?: RosterDecl["slots"];
}

export interface InstallationInput<
  R extends AnyRole = AnyRole,
  P extends AnyProtocol = AnyProtocol,
> {
  readonly name: string;
  readonly profile?: "m1" | undefined;
  readonly roles: readonly R[];
  readonly classes: readonly AnyAuthClass[];
  readonly root: AnyProtocol;
  readonly protocols: readonly P[];
  readonly checks?: readonly AnyCheck[] | undefined;
  readonly actions?: readonly AnyAction[] | undefined;
  readonly messages?: readonly AnyMessageKind[] | undefined;
  readonly roster: NoInfer<RosterInput<R["name"], BindingFieldOf<P>, P["name"]>>;
  readonly hooks?: HooksDecl | undefined;
  readonly rules?: JsonObject | undefined;
}

export interface Installation {
  readonly kind: "installation";
  readonly name: string;
  readonly profile?: "m1";
  readonly roles: readonly AnyRole[];
  readonly classes: readonly AnyAuthClass[];
  readonly root: AnyProtocol;
  readonly protocols: readonly AnyProtocol[];
  readonly checks: readonly AnyCheck[];
  readonly actions: readonly AnyAction[];
  readonly messages: readonly AnyMessageKind[];
  readonly roster: RosterInput;
  readonly hooks?: HooksDecl;
  readonly rules?: JsonObject;
}

export function installation<R extends AnyRole, P extends AnyProtocol>(
  def: InstallationInput<R, P>,
): Installation {
  return Object.freeze({
    kind: "installation",
    name: def.name,
    ...(def.profile !== undefined ? { profile: def.profile } : {}),
    roles: Object.freeze([...def.roles]),
    classes: Object.freeze([...def.classes]),
    root: def.root,
    protocols: Object.freeze([...def.protocols]),
    checks: Object.freeze([...(def.checks ?? [])]),
    actions: Object.freeze([...(def.actions ?? [])]),
    messages: Object.freeze([...(def.messages ?? [])]),
    roster: def.roster,
    ...(def.hooks !== undefined ? { hooks: def.hooks } : {}),
    ...(def.rules !== undefined ? { rules: def.rules } : {}),
  });
}

function fail(path: string, message: string): never {
  throw new SpecCompileError(path, message);
}

function checkId(value: string, path: string): string {
  if (!ID_RE.test(value)) {
    fail(path, `invalid identifier ${JSON.stringify(value)}`);
  }
  return value;
}

function checkNsOrId(value: string, path: string): string {
  if (!NS_OR_ID_RE.test(value)) {
    fail(path, `invalid namespaced id ${JSON.stringify(value)}`);
  }
  return value;
}

function checkNsId(value: string, path: string): string {
  if (!NS_ID_RE.test(value)) {
    fail(path, `invalid namespaced id ${JSON.stringify(value)}`);
  }
  return value;
}

function checkValidatorId(value: string, path: string): string {
  if (!VALIDATOR_RE.test(value)) {
    fail(path, `invalid validator id ${JSON.stringify(value)}`);
  }
  return value;
}

function checkPositiveInt(value: number, path: string): number {
  if (!Number.isSafeInteger(value) || value < 1) {
    fail(path, `expected positive safe integer, got ${String(value)}`);
  }
  return value;
}

function checkFinite(value: number, path: string): number {
  if (!Number.isFinite(value)) {
    fail(path, `expected finite number, got ${String(value)}`);
  }
  return value;
}

function stableEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") {
    return false;
  }
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!stableEqual(a[i], b[i])) return false;
    }
    return true;
  }
  if (Array.isArray(b)) return false;
  let aCount = 0;
  for (const key in a) {
    if (!Object.prototype.hasOwnProperty.call(a, key)) continue;
    const av: unknown = Reflect.get(a, key);
    if (av === undefined) continue;
    aCount++;
    if (!Object.prototype.hasOwnProperty.call(b, key)) return false;
    if (!stableEqual(av, Reflect.get(b, key))) return false;
  }
  let bCount = 0;
  for (const key in b) {
    if (!Object.prototype.hasOwnProperty.call(b, key)) continue;
    if (Reflect.get(b, key) !== undefined) bCount++;
  }
  return aCount === bCount;
}

interface CompileCtx {
  readonly schemas: Record<string, TypeSchema>;
  readonly checks: Record<string, CheckDecl>;
  readonly actions: Record<string, ActionDecl>;
  readonly messages: Record<string, MessageDecl>;
  readonly roleNames: Set<string>;
  readonly classNames: Set<string>;
  readonly protocolNames: Set<string>;
  readonly visitedContracts: Set<string>;
}

function registerSchema(ctx: CompileCtx, name: string, schema: TypeSchema, path: string): void {
  checkId(name, path);
  const existing = ctx.schemas[name];
  if (existing !== undefined) {
    if (!stableEqual(existing, schema)) {
      fail(path, `conflicting schema definition for ${JSON.stringify(name)}`);
    }
    return;
  }
  ctx.schemas[name] = schema;
}

const EMPTY_FIELDS: ReadonlySet<string> = new Set();
const VALID_BRIEF_PIECES: ReadonlySet<string> = new Set([
  "you",
  "owes",
  "guide",
  "asked",
  "parentOrder",
  "file",
  "summary",
]);

function validateBriefPieces(pieces: readonly BriefPiece[], path: string): readonly BriefPiece[] {
  const seen = new Set<string>();
  for (const piece of pieces) {
    if (!VALID_BRIEF_PIECES.has(piece)) {
      fail(path, `unknown brief piece ${JSON.stringify(piece)}`);
    }
    if (seen.has(piece)) {
      fail(path, `duplicate brief piece ${JSON.stringify(piece)}`);
    }
    seen.add(piece);
  }
  return [...pieces];
}

function schemaFieldSet(ctx: CompileCtx, name: string): Set<string> {
  let cur: TypeSchema | undefined = ctx.schemas[name];
  for (let i = 0; i < 32 && cur !== undefined; i += 1) {
    if (cur.kind === "struct") {
      return new Set(Object.keys(cur.fields));
    }
    if (cur.kind === "ref") {
      cur = ctx.schemas[cur.schema];
      continue;
    }
    break;
  }
  return new Set();
}

function validateWireSchema(schema: TypeSchema, path: string): TypeSchema {
  if (schema.description !== undefined && schema.description.length === 0) {
    fail(`${path}.description`, "description must be non-empty");
  }
  if (schema.guide !== undefined) {
    const allowed = schema.kind === "struct" ? new Set(Object.keys(schema.fields)) : EMPTY_FIELDS;
    validateTemplate(schema.guide, allowed, `${path}.guide`);
  }
  switch (schema.kind) {
    case "string":
      if (schema.brand !== undefined && schema.brand.length === 0) {
        fail(`${path}.brand`, "brand must be non-empty");
      }
      if (schema.maxLength !== undefined) {
        checkPositiveInt(schema.maxLength, `${path}.maxLength`);
      }
      if (schema.validator !== undefined) {
        checkValidatorId(schema.validator, `${path}.validator`);
      }
      return schema;
    case "number":
      if (schema.brand !== undefined && schema.brand.length === 0) {
        fail(`${path}.brand`, "brand must be non-empty");
      }
      if (schema.min !== undefined) checkFinite(schema.min, `${path}.min`);
      if (schema.max !== undefined) checkFinite(schema.max, `${path}.max`);
      if (schema.exclusiveMin !== undefined) {
        checkFinite(schema.exclusiveMin, `${path}.exclusiveMin`);
      }
      if (schema.exclusiveMax !== undefined) {
        checkFinite(schema.exclusiveMax, `${path}.exclusiveMax`);
      }
      return schema;
    case "boolean":
      if (schema.brand !== undefined && schema.brand.length === 0) {
        fail(`${path}.brand`, "brand must be non-empty");
      }
      return schema;
    case "literal":
      if (typeof schema.value === "number") {
        checkFinite(schema.value, `${path}.value`);
      }
      return schema;
    case "enum": {
      const seen = new Set<string>();
      for (const v of schema.values) {
        if (v.length === 0) fail(`${path}.values`, "enum values must be non-empty");
        if (seen.has(v)) fail(`${path}.values`, `duplicate enum value ${JSON.stringify(v)}`);
        seen.add(v);
      }
      return schema;
    }
    case "ref":
      checkId(schema.schema, `${path}.schema`);
      return schema;
    case "array":
    case "struct":
    case "union":
      return schema;
    default:
      return exhaustive(schema);
  }
}

function lowerFieldMap(
  ctx: CompileCtx,
  map: Readonly<Record<string, AnyFieldSchemaEntry>>,
  path: string,
): Record<string, StructFieldDecl> {
  const out: Record<string, StructFieldDecl> = {};
  for (const [k, entry] of Object.entries(map)) {
    if (k.length === 0) fail(path, "struct field name must be non-empty");
    if (entry.kind === "optional") {
      out[k] = { schema: lowerTypeDef(ctx, entry.inner, `${path}.${k}`), optional: true };
    } else {
      out[k] = { schema: lowerTypeDef(ctx, entry, `${path}.${k}`) };
    }
  }
  return out;
}

function lowerStructType(ctx: CompileCtx, s: AnyStructType, path: string): TypeSchema {
  if (s.node.tag !== "struct") {
    fail(path, "expected struct schema");
  }
  if (s.node.validator !== undefined) {
    checkValidatorId(s.node.validator, `${path}.validator`);
  }
  return validateWireSchema(
    {
      kind: "struct",
      fields: lowerFieldMap(ctx, s.node.fields, `${path}.fields`),
      ...(s.node.validator !== undefined ? { validator: s.node.validator } : {}),
      ...s.node.annotations,
    },
    path,
  );
}

function lowerContract(ctx: CompileCtx, c: AnyContract, path: string): string {
  checkId(c.name, `${path}.name`);
  if (!ctx.visitedContracts.has(c.name)) {
    ctx.visitedContracts.add(c.name);
    const lowered = lowerTypeDef(ctx, c.schema, `schemas.${c.name}`);
    registerSchema(ctx, c.name, lowered, `schemas.${c.name}`);
  } else {
    const lowered = lowerTypeDef(ctx, c.schema, `schemas.${c.name}`);
    registerSchema(ctx, c.name, lowered, `schemas.${c.name}`);
  }
  return c.name;
}

function lowerTypeDef(ctx: CompileCtx, def: AnyTypeDef, path: string): TypeSchema {
  if (def.kind === "contract") {
    const name = lowerContract(ctx, def, path);
    return { kind: "ref", schema: name };
  }
  const node = def.node;
  switch (node.tag) {
    case "primitive":
      return validateWireSchema(node.wire, path);
    case "array":
      return validateWireSchema(
        {
          kind: "array",
          item: lowerTypeDef(ctx, node.item, `${path}.item`),
          ...(node.nonEmpty !== undefined ? { nonEmpty: node.nonEmpty } : {}),
          ...node.annotations,
        },
        path,
      );
    case "struct":
      if (node.validator !== undefined) {
        checkValidatorId(node.validator, `${path}.validator`);
      }
      return validateWireSchema(
        {
          kind: "struct",
          fields: lowerFieldMap(ctx, node.fields, `${path}.fields`),
          ...(node.validator !== undefined ? { validator: node.validator } : {}),
          ...node.annotations,
        },
        path,
      );
    case "tagged": {
      if (node.tagKey.length === 0) fail(path, "tag key must be non-empty");
      if (node.tagValue.length === 0) fail(path, "tag value must be non-empty");
      if (node.validator !== undefined) {
        checkValidatorId(node.validator, `${path}.validator`);
      }
      const fields: Record<string, StructFieldDecl> = {
        [node.tagKey]: { schema: { kind: "literal", value: node.tagValue } },
        ...lowerFieldMap(ctx, node.fields, `${path}.fields`),
      };
      return validateWireSchema(
        {
          kind: "struct",
          fields,
          ...(node.validator !== undefined ? { validator: node.validator } : {}),
          ...node.annotations,
        },
        path,
      );
    }
    case "union": {
      if (node.tagKey.length === 0) fail(path, "union tag must be non-empty");
      const entries = Object.entries(node.variants);
      if (entries.length === 0) fail(path, "union must have at least one variant");
      const variants: Record<string, TypeSchema> = {};
      for (const [k, v] of entries) {
        if (k.length === 0) fail(`${path}.variants`, "union variant name must be non-empty");
        variants[k] = lowerStructType(ctx, v, `${path}.variants.${k}`);
      }
      return validateWireSchema(
        {
          kind: "union",
          tag: node.tagKey,
          variants,
          ...node.annotations,
        },
        path,
      );
    }
    default:
      return exhaustive(node);
  }
}

function validateObserveParams(
  value: unknown,
  inputFields: ReadonlySet<string>,
  path: string,
): void {
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      validateObserveParams(value[i], inputFields, `${path}[${String(i)}]`);
    }
    return;
  }
  if (typeof value !== "object" || value === null) return;
  const entries = Object.entries(value);
  if (Object.hasOwn(value, "$check")) {
    if (entries.length !== 1) {
      fail(path, "$check reference must be a single-key object");
    }
    const target: unknown = Reflect.get(value, "$check");
    if (typeof target !== "string" || target.length === 0) {
      fail(`${path}.$check`, "$check reference must name a non-empty check input field");
    }
    if (!inputFields.has(target)) {
      fail(`${path}.$check`, `unknown check input field ${JSON.stringify(target)}`);
    }
    return;
  }
  for (const [k, v] of entries) {
    validateObserveParams(v, inputFields, `${path}.${k}`);
  }
}

function isJsonObject(value: JsonValue): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function lowerCheckObserve(
  obs: CheckObserveDecl,
  inputFields: ReadonlySet<string>,
  path: string,
): CheckObserveDecl {
  if (!OBSERVER_RE.test(obs.observer)) {
    fail(`${path}.observer`, `invalid observer id ${JSON.stringify(obs.observer)}`);
  }
  const params = assertJsonValue(obs.params, `${path}.params`);
  if (!isJsonObject(params)) {
    fail(`${path}.params`, "observe.params must be a JSON object");
  }
  validateObserveParams(params, inputFields, `${path}.params`);
  return { observer: obs.observer, params };
}

function registerCheck(ctx: CompileCtx, c: AnyCheck, path: string): string {
  checkNsOrId(c.id, `${path}.id`);
  const input = lowerContract(ctx, c.input, `${path}.input`);
  if (c.evaluator !== undefined) {
    if (!VALIDATOR_RE.test(c.evaluator) && !isValidEvaluatorId(c.evaluator)) {
      fail(
        `${path}.evaluator`,
        `evaluator id ${JSON.stringify(c.evaluator)} must be a std evaluator telar.std/<name>/<v> or <installation>/evaluator/<name>/<v>`,
      );
    }
  }
  if (c.evaluator !== undefined && c.observe !== undefined) {
    fail(`${path}.observe`, "check cannot declare both evaluator and observe");
  }
  const inputFields = schemaFieldSet(ctx, input);
  const observe =
    c.observe !== undefined
      ? lowerCheckObserve(c.observe, inputFields, `${path}.observe`)
      : undefined;
  if (c.guide !== undefined) {
    validateTemplate(c.guide, inputFields, `${path}.guide`);
  }
  const decl: CheckDecl = {
    input,
    ...(c.evaluator !== undefined ? { evaluator: c.evaluator } : {}),
    ...(observe !== undefined ? { observe } : {}),
    ...(c.advisory === true ? { advisory: true } : {}),
    ...(c.guide !== undefined ? { guide: c.guide } : {}),
  };
  const existing = ctx.checks[c.id];
  if (existing !== undefined && !stableEqual(existing, decl)) {
    fail(path, `conflicting check definition for ${JSON.stringify(c.id)}`);
  }
  ctx.checks[c.id] = decl;
  return c.id;
}

function registerAction(ctx: CompileCtx, a: AnyAction, path: string): string {
  if (!isValidActionId(a.id)) {
    fail(
      `${path}.id`,
      `action id ${JSON.stringify(a.id)} must match <installation>/action/<name>/<version>; std actions are telar.std/action/<name>/1`,
    );
  }
  const input = lowerContract(ctx, a.input, `${path}.input`);
  const output = lowerContract(ctx, a.output, `${path}.output`);
  if (a.class !== undefined && !ctx.classNames.has(a.class.name)) {
    fail(`${path}.class`, `unknown class ${JSON.stringify(a.class.name)}`);
  }
  const revert =
    a.revert !== undefined ? registerAction(ctx, a.revert, `${path}.revert`) : undefined;
  const release =
    a.release !== undefined ? registerAction(ctx, a.release, `${path}.release`) : undefined;
  if (a.guide !== undefined) {
    const allowed = new Set([...schemaFieldSet(ctx, input), ...schemaFieldSet(ctx, output)]);
    validateTemplate(a.guide, allowed, `${path}.guide`);
  }
  const decl: ActionDecl = {
    input,
    output,
    ...(a.class !== undefined ? { class: a.class.name } : {}),
    ...(revert !== undefined ? { revert } : {}),
    ...(release !== undefined ? { release } : {}),
    ...(a.reversible !== undefined ? { reversible: a.reversible } : {}),
    ...(a.guide !== undefined ? { guide: a.guide } : {}),
  };
  const existing = ctx.actions[a.id];
  if (existing !== undefined && !stableEqual(existing, decl)) {
    fail(path, `conflicting action definition for ${JSON.stringify(a.id)}`);
  }
  ctx.actions[a.id] = decl;
  return a.id;
}

function validateTemplate(
  template: string,
  declaredFields: ReadonlySet<string>,
  path: string,
): void {
  if (template.length === 0) fail(path, "template must be non-empty");
  let rest = template;
  while (rest.length > 0) {
    const open = rest.indexOf("{{");
    if (open === -1) {
      if (rest.includes("}}")) fail(path, "unexpected `}}` in template");
      break;
    }
    if (rest.slice(0, open).includes("}}")) fail(path, "unexpected `}}` in template");
    const after = rest.slice(open + 2);
    const close = after.indexOf("}}");
    if (close === -1) fail(path, "unclosed `{{` in template");
    const key = after.slice(0, close);
    const first = key[0] ?? "";
    if (
      key.length === 0 ||
      key.includes("{") ||
      key.includes("}") ||
      LOGIC_PREFIXES.has(first) ||
      /\s/.test(key)
    ) {
      fail(path, `invalid template placeholder ${JSON.stringify(key)}`);
    }
    if (!declaredFields.has(key)) {
      fail(path, `unknown template placeholder ${JSON.stringify(key)}`);
    }
    rest = after.slice(close + 2);
  }
}

function isMessageFieldName(value: unknown): value is "id" | "kind" | "toRole" | "case" {
  return value === "id" || value === "kind" || value === "toRole" || value === "case";
}

function lowerMissArg(arg: MissArgInput, path: string): MissArgDecl {
  if (
    typeof arg === "object" &&
    arg !== null &&
    "kind" in arg &&
    arg.kind === "message-arg" &&
    "field" in arg &&
    isMessageFieldName(arg.field)
  ) {
    return { $message: arg.field };
  }
  if (
    typeof arg === "object" &&
    arg !== null &&
    "kind" in arg &&
    arg.kind === "literal-ref" &&
    "value" in arg
  ) {
    return { $literal: assertJsonValue(arg.value, path) };
  }
  return { $literal: assertJsonValue(arg, path) };
}

function lowerMissAction(ctx: CompileCtx, action: MissActionDef, path: string): MissActionDecl {
  if (action.kind === "redeliver") {
    return { kind: "redeliver" };
  }
  checkId(action.protocol.name, `${path}.protocol`);
  if (!ctx.roleNames.has(action.forRole.name)) {
    fail(`${path}.forRole`, `unknown role ${JSON.stringify(action.forRole.name)}`);
  }
  const dataMap: Record<string, MissArgDecl> = {};
  for (const [k, v] of Object.entries(action.data)) {
    dataMap[k] = lowerMissArg(v, `${path}.dataMap.${k}`);
  }
  return {
    kind: "open",
    protocol: action.protocol.name,
    forRole: action.forRole.name,
    dataMap,
  };
}

function lowerAck(ctx: CompileCtx, ackDef: AckDef, path: string): SpecAckDecl {
  if (ackDef.kind === "none") {
    return { kind: "none" };
  }
  const within = checkPositiveInt(ackDef.within, `${path}.within`);
  const [first, ...rest] = ackDef.onMiss;
  const onMiss: NonEmpty<MissActionDecl> = [
    lowerMissAction(ctx, first, `${path}.onMiss[0]`),
    ...rest.map((item, idx) => lowerMissAction(ctx, item, `${path}.onMiss[${String(idx + 1)}]`)),
  ];
  if (ackDef.kind === "read") {
    return { kind: "read", within, onMiss };
  }
  const shape = ackDef.shape === "ack" ? "ack" : lowerContract(ctx, ackDef.shape, `${path}.shape`);
  return { kind: "answer", shape, within, onMiss };
}

function registerMessage(ctx: CompileCtx, m: AnyMessageKind, path: string): string {
  checkId(m.name, `${path}.name`);
  const payloadName = lowerContract(ctx, m.payload, `${path}.payload`);
  const payloadSchema = ctx.schemas[payloadName];
  if (payloadSchema === undefined || payloadSchema.kind !== "struct") {
    fail(`${path}.payload`, `message payload ${JSON.stringify(payloadName)} must be a struct`);
  }
  validateTemplate(
    m.template.template,
    new Set(Object.keys(payloadSchema.fields)),
    `${path}.template`,
  );
  const ack = lowerAck(ctx, m.ack, `${path}.ack`);
  const decl: MessageDecl = {
    payload: payloadName,
    template: m.template.template,
    ack,
  };
  const existing = ctx.messages[m.name];
  if (existing !== undefined && !stableEqual(existing, decl)) {
    fail(path, `conflicting message definition for ${JSON.stringify(m.name)}`);
  }
  ctx.messages[m.name] = decl;
  return m.name;
}

function lowerArgMap(map: Rec<unknown>, path: string): Record<string, ArgValue> {
  const out: Record<string, ArgValue> = {};
  for (const [k, v] of Object.entries(map)) {
    if (v === undefined) continue;
    out[k] = liftArg(v, `${path}.${k}`);
  }
  return out;
}

function lowerBoundSpec(
  ctx: CompileCtx,
  spec: BoundSpecInput,
  caseFields: ReadonlySet<string>,
  path: string,
): BoundDecl {
  const max = checkPositiveInt(spec.max, `${path}.max`);
  if (!ctx.roleNames.has(spec.onLimit.name)) {
    fail(`${path}.onLimit`, `unknown role ${JSON.stringify(spec.onLimit.name)}`);
  }
  const guideText = spec.guide?.template;
  if (guideText !== undefined) {
    validateTemplate(guideText, caseFields, `${path}.guide`);
  }
  if (spec.byField !== undefined && Object.keys(spec.byField.values).length > 0) {
    const fieldName =
      typeof spec.byField.field === "string" ? spec.byField.field : spec.byField.field.name;
    if (fieldName.length === 0) fail(`${path}.byField.field`, "field name must be non-empty");
    const values: Record<string, number> = {};
    for (const [k, v] of Object.entries(spec.byField.values)) {
      values[k] = checkPositiveInt(v, `${path}.byField.values.${k}`);
    }
    return {
      max,
      byField: { field: fieldName, values },
      onLimit: spec.onLimit.name,
      ...(guideText !== undefined ? { guide: guideText } : {}),
    };
  }
  return {
    max,
    onLimit: spec.onLimit.name,
    ...(guideText !== undefined ? { guide: guideText } : {}),
  };
}

function isPlainRecord(value: unknown): value is Rec<unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) && !isArgRef(value);
}

function lowerNeed(
  ctx: CompileCtx,
  need: Need,
  caseFields: ReadonlySet<string>,
  slotNames: ReadonlySet<string>,
  path: string,
  inAny = false,
): NeedDecl {
  const guideProp = (extraFields?: ReadonlySet<string>): { readonly guide?: string } => {
    if (need.guide === undefined) return {};
    const allowed =
      extraFields === undefined ? caseFields : new Set([...caseFields, ...extraFields]);
    validateTemplate(need.guide, allowed, `${path}.guide`);
    return { guide: need.guide };
  };
  switch (need.kind) {
    case "check-need": {
      const id = registerCheck(ctx, need.check, `${path}.check`);
      if (inAny && need.check.advisory === true) {
        fail(`${path}.check`, `advisory check ${JSON.stringify(id)} cannot appear inside any`);
      }
      const checkInput = ctx.checks[id]?.input;
      const extra = checkInput !== undefined ? schemaFieldSet(ctx, checkInput) : undefined;
      return {
        kind: "check",
        check: id,
        args: lowerArgMap(need.args, `${path}.args`),
        ...(need.expect === false ? { expect: false } : {}),
        ...guideProp(extra),
      };
    }
    case "any-need": {
      const [first, second, ...rest] = need.of;
      return {
        kind: "any",
        of: [
          lowerNeed(ctx, first, caseFields, slotNames, `${path}.of[0]`, true),
          lowerNeed(ctx, second, caseFields, slotNames, `${path}.of[1]`, true),
          ...rest.map((item, idx) =>
            lowerNeed(ctx, item, caseFields, slotNames, `${path}.of[${String(idx + 2)}]`, true),
          ),
        ],
        ...guideProp(),
      };
    }
    case "answer-need": {
      const [firstRole, ...restRoles] = need.roles;
      for (const r of need.roles) {
        if (!ctx.roleNames.has(r.name)) {
          fail(`${path}.roles`, `unknown role ${JSON.stringify(r.name)}`);
        }
      }
      const shape = lowerContract(ctx, need.shape, `${path}.shape`);
      return {
        kind: "answer",
        roles: [firstRole.name, ...restRoles.map((r) => r.name)],
        shape,
        ...(need.variants !== undefined ? { variants: [...need.variants] } : {}),
        ...(need.seatLabel !== undefined
          ? { seatLabel: { key: need.seatLabel.key, values: [...need.seatLabel.values] } }
          : {}),
        ...guideProp(),
      };
    }
    case "auth-need": {
      if (!ctx.classNames.has(need.cls.name)) {
        fail(`${path}.class`, `unknown class ${JSON.stringify(need.cls.name)}`);
      }
      return { kind: "authorization", class: need.cls.name, ...guideProp() };
    }
    case "auth-from-field-need": {
      const [firstCls, ...restCls] = need.allowed;
      for (const cls of need.allowed) {
        if (!ctx.classNames.has(cls.name)) {
          fail(`${path}.allowedClasses`, `unknown class ${JSON.stringify(cls.name)}`);
        }
      }
      return {
        kind: "authorization",
        classFromCaseField: need.field,
        allowedClasses: [firstCls.name, ...restCls.map((c) => c.name)],
        ...guideProp(),
      };
    }
    case "children-need": {
      const where =
        need.where === undefined
          ? undefined
          : {
              childField:
                typeof need.where.childField === "string"
                  ? need.where.childField
                  : need.where.childField.name,
              parentField:
                typeof need.where.parentField === "string"
                  ? need.where.parentField
                  : need.where.parentField.name,
            };
      const protocol =
        need.protocol !== undefined ? checkId(need.protocol.name, `${path}.protocol`) : undefined;
      if (need.condition === "ended") {
        return {
          kind: "children",
          condition: "ended",
          allowEmpty: need.allowEmpty,
          ...(protocol !== undefined ? { protocol } : {}),
          ...(where !== undefined ? { where } : {}),
          ...guideProp(),
        };
      }
      if (need.condition === "any-ended-in" && need.allowEmpty) {
        fail(
          `${path}.allowEmpty`,
          'allowEmpty cannot be true when children condition is "any-ended-in"',
        );
      }
      if (need.states !== undefined) {
        if (need.state !== undefined) {
          fail(path, "cannot specify both state and states");
        }
        if (need.condition === "state") {
          fail(`${path}.states`, 'states is forbidden when children condition is "state"');
        }
        const seen = new Set<string>();
        const checked: string[] = [];
        for (const [idx, st] of need.states.entries()) {
          checkId(st, `${path}.states[${String(idx)}]`);
          if (seen.has(st)) {
            fail(
              `${path}.states[${String(idx)}]`,
              `duplicate children state ${JSON.stringify(st)}`,
            );
          }
          seen.add(st);
          checked.push(st);
        }
        const [first, ...rest] = checked;
        if (first === undefined) {
          fail(`${path}.states`, "children states must not be empty");
        }
        const states: NonEmpty<string> = [first, ...rest];
        const common = {
          kind: "children" as const,
          states,
          ...(protocol !== undefined ? { protocol } : {}),
          ...(where !== undefined ? { where } : {}),
          ...guideProp(),
        };
        return need.condition === "any-ended-in"
          ? { ...common, condition: "any-ended-in", allowEmpty: false }
          : { ...common, condition: need.condition, allowEmpty: need.allowEmpty };
      }
      if (need.state === undefined) {
        fail(`${path}.state`, "state is required for children condition");
      }
      checkId(need.state, `${path}.state`);
      const common = {
        kind: "children" as const,
        state: need.state,
        ...(protocol !== undefined ? { protocol } : {}),
        ...(where !== undefined ? { where } : {}),
        ...guideProp(),
      };
      return need.condition === "any-ended-in"
        ? { ...common, condition: "any-ended-in", allowEmpty: false }
        : { ...common, condition: need.condition, allowEmpty: need.allowEmpty };
    }
    case "message-need": {
      const messageKind = registerMessage(ctx, need.message, `${path}.messageKind`);
      const [firstRole, ...restRoles] = need.from;
      for (const r of need.from) {
        if (!ctx.roleNames.has(r.name)) {
          fail(`${path}.fromRoles`, `unknown role ${JSON.stringify(r.name)}`);
        }
      }
      const msgPayload = ctx.messages[messageKind]?.payload;
      const extra = msgPayload !== undefined ? schemaFieldSet(ctx, msgPayload) : undefined;
      return {
        kind: "message",
        messageKind,
        fromRoles: [firstRole.name, ...restRoles.map((r) => r.name)],
        ...guideProp(extra),
      };
    }
    case "bound-reached-need":
      return { kind: "bound-reached", step: checkId(need.step, `${path}.step`), ...guideProp() };
    case "cases-ended-need":
      return { kind: "cases-ended", field: need.field, ...guideProp() };
    case "parent-need":
      return {
        kind: "parent",
        parentField: need.parentField,
        op: need.op,
        childField: need.childField,
        ...guideProp(),
      };
    case "slot-need": {
      checkId(need.slot, `${path}.slot`);
      if (!slotNames.has(need.slot)) {
        fail(`${path}.slot`, `unknown slot ${JSON.stringify(need.slot)}`);
      }
      return {
        kind: "slot",
        slot: need.slot,
        ...guideProp(),
      };
    }
    default:
      return exhaustive(need);
  }
}

function lowerEffect(ctx: CompileCtx, eff: Effect, path: string): EffectDecl {
  switch (eff.kind) {
    case "call-action-effect": {
      const id = registerAction(ctx, eff.action, `${path}.action`);
      return { kind: "call-action", action: id, args: lowerArgMap(eff.args, `${path}.args`) };
    }
    case "record-data-effect": {
      if (isPlainRecord(eff.source)) {
        return {
          kind: "record-data",
          mode: eff.mode,
          targetField: eff.targetField,
          valueMap: lowerArgMap(eff.source, `${path}.valueMap`),
        };
      }
      return {
        kind: "record-data",
        mode: eff.mode,
        targetField: eff.targetField,
        value: liftArg(eff.source, `${path}.value`),
      };
    }
    case "open-child-effect": {
      checkId(eff.protocol.name, `${path}.protocol`);
      const under = eff.under !== undefined ? checkId(eff.under.name, `${path}.under`) : undefined;
      if (!ctx.roleNames.has(eff.forRole.name)) {
        fail(`${path}.forRole`, `unknown role ${JSON.stringify(eff.forRole.name)}`);
      }
      return {
        kind: "open-child",
        protocol: eff.protocol.name,
        ...(under !== undefined ? { under } : {}),
        forRole: eff.forRole.name,
        ...(eff.seatScopeFrom !== undefined ? { seatScopeFromField: eff.seatScopeFrom } : {}),
        dataMap: lowerArgMap(eff.data, `${path}.dataMap`),
      };
    }
    case "emit-message-effect": {
      const messageKind = registerMessage(ctx, eff.message, `${path}.messageKind`);
      if (!ctx.roleNames.has(eff.toRole.name)) {
        fail(`${path}.toRole`, `unknown role ${JSON.stringify(eff.toRole.name)}`);
      }
      return {
        kind: "emit-message",
        messageKind,
        toRole: eff.toRole.name,
        ...(eff.payload !== undefined
          ? { payloadMap: lowerArgMap(eff.payload, `${path}.payloadMap`) }
          : {}),
      };
    }
    case "cancel-children-effect":
      return {
        kind: "cancel-children",
        reason: liftArg(eff.reason, `${path}.reason`),
      };
    default:
      return exhaustive(eff);
  }
}

interface LoweredProtocolData {
  readonly dataName: string;
  readonly openDataName?: string;
  readonly engineManagedFields?: Rec<EngineManagedFieldPolicy>;
}

function isContract(value: ProtocolDataInput): value is AnyContract {
  return "kind" in value && value.kind === "contract";
}

function isFieldSchemaEntry(value: unknown): value is AnyFieldSchemaEntry {
  return (
    typeof value === "object" &&
    value !== null &&
    "kind" in value &&
    (value.kind === "type" || value.kind === "contract" || value.kind === "optional")
  );
}

function extractPlainFieldMap(value: object, protoName: string): FieldSchemaMap {
  const out: Record<string, AnyFieldSchemaEntry> = {};
  for (const [k, v] of Object.entries(value)) {
    if (!isFieldSchemaEntry(v)) {
      fail(`protocols.${protoName}.data.${k}`, "expected a schema or optional schema");
    }
    out[k] = v;
  }
  return out;
}

function lowerProtocolFieldMap(
  ctx: CompileCtx,
  entries: ProtocolFieldMap,
  protoName: string,
  dataNameOverride: string | undefined,
  openDataNameOverride: string | undefined,
): LoweredProtocolData {
  const dataName = dataNameOverride ?? `${protoName}-data`;
  const openDataName = openDataNameOverride ?? `${protoName}-open-data`;
  const dataFields: Record<string, StructFieldDecl> = {};
  const openFields: Record<string, StructFieldDecl> = {};
  const engineManaged: Record<string, EngineManagedFieldPolicy> = {};
  let hasEngine = false;

  for (const [k, entry] of Object.entries(entries)) {
    const isEngine = entry.kind === "engine-field";
    const schemaEntry: AnyFieldSchemaEntry = isEngine ? entry.schema : entry;
    const decl: StructFieldDecl =
      schemaEntry.kind === "optional"
        ? {
            schema: lowerTypeDef(ctx, schemaEntry.inner, `protocols.${protoName}.data.${k}`),
            optional: true,
          }
        : { schema: lowerTypeDef(ctx, schemaEntry, `protocols.${protoName}.data.${k}`) };
    dataFields[k] = decl;
    if (isEngine) {
      hasEngine = true;
      if (entry.policy !== undefined) {
        engineManaged[k] = entry.policy;
      }
    } else {
      openFields[k] = decl;
    }
  }

  registerSchema(ctx, dataName, { kind: "struct", fields: dataFields }, `schemas.${dataName}`);
  if (!hasEngine) {
    return { dataName };
  }
  registerSchema(
    ctx,
    openDataName,
    { kind: "struct", fields: openFields },
    `schemas.${openDataName}`,
  );
  return {
    dataName,
    openDataName,
    ...(Object.keys(engineManaged).length > 0 ? { engineManagedFields: engineManaged } : {}),
  };
}

function lowerProtocolData(ctx: CompileCtx, p: AnyProtocol): LoweredProtocolData {
  const meta = readFieldTableMeta(p.data);
  if (meta !== undefined) {
    return lowerProtocolFieldMap(ctx, meta.entries, p.name, p.dataName, p.openDataName);
  }
  if (isContract(p.data)) {
    const dataName = lowerContract(ctx, p.data, `protocols.${p.name}.data`);
    return { dataName };
  }
  return lowerProtocolFieldMap(
    ctx,
    extractPlainFieldMap(p.data, p.name),
    p.name,
    p.dataName,
    p.openDataName,
  );
}

function lowerProtocol(ctx: CompileCtx, p: AnyProtocol): ProtocolDecl {
  const ppath = `protocols.${p.name}`;
  checkId(p.name, `${ppath}.name`);
  const stateSet = new Set<string>();
  for (const s of p.states) {
    checkId(s, `${ppath}.states`);
    if (stateSet.has(s)) fail(`${ppath}.states`, `duplicate state ${JSON.stringify(s)}`);
    stateSet.add(s);
  }
  if (!stateSet.has(p.start)) {
    fail(`${ppath}.start`, `start state ${JSON.stringify(p.start)} not in states`);
  }
  const finalSet = new Set<string>();
  for (const f of p.final) {
    if (!stateSet.has(f)) fail(`${ppath}.final`, `final state ${JSON.stringify(f)} not in states`);
    if (finalSet.has(f)) fail(`${ppath}.final`, `duplicate final state ${JSON.stringify(f)}`);
    finalSet.add(f);
  }
  const standingSet = new Set<string>();
  const standing: string[] = [];
  for (const st of p.standing ?? []) {
    if (!stateSet.has(st)) {
      fail(`${ppath}.standing`, `standing state ${JSON.stringify(st)} not in states`);
    }
    if (standingSet.has(st)) {
      fail(`${ppath}.standing`, `duplicate standing state ${JSON.stringify(st)}`);
    }
    if (finalSet.has(st)) {
      fail(`${ppath}.standing`, `standing state ${JSON.stringify(st)} cannot be final`);
    }
    standingSet.add(st);
    standing.push(st);
  }
  const slots: Record<string, NonEmpty<string>> = {};
  const slotNames = new Set<string>();
  for (const [slotName, states] of Object.entries(p.slots ?? {})) {
    const slotPath = `${ppath}.slots.${slotName}`;
    checkId(slotName, slotPath);
    if (states.length === 0) {
      fail(slotPath, `slot ${JSON.stringify(slotName)} must list at least one state`);
    }
    const seen = new Set<string>();
    const list: string[] = [];
    for (const [si, st] of states.entries()) {
      const stPath = `${slotPath}[${String(si)}]`;
      if (!stateSet.has(st)) fail(stPath, `unknown slot state ${JSON.stringify(st)}`);
      if (seen.has(st)) fail(stPath, `duplicate slot state ${JSON.stringify(st)}`);
      if (finalSet.has(st)) fail(stPath, `slot state ${JSON.stringify(st)} cannot be final`);
      seen.add(st);
      list.push(st);
    }
    const [firstSt, ...restSt] = list;
    if (firstSt === undefined) {
      fail(slotPath, `slot ${JSON.stringify(slotName)} must list at least one state`);
    }
    slots[slotName] = [firstSt, ...restSt];
    slotNames.add(slotName);
  }

  const data = lowerProtocolData(ctx, p);
  const caseFields = schemaFieldSet(ctx, data.dataName);
  if (p.guide !== undefined) {
    validateTemplate(p.guide, caseFields, `${ppath}.guide`);
  }
  const brief = p.brief !== undefined ? validateBriefPieces(p.brief, `${ppath}.brief`) : undefined;
  const display =
    p.display !== undefined ? lowerDisplay(p.display, caseFields, `${ppath}.display`) : undefined;

  const roleViews: Record<string, ViewPolicyDecl> = {};
  for (const rv of p.roleViews) {
    if (!ctx.roleNames.has(rv.role.name)) {
      fail(`${ppath}.roleViews`, `unknown role ${JSON.stringify(rv.role.name)}`);
    }
    roleViews[rv.role.name] = {
      view: rv.view,
      ...(rv.includePredecessor !== undefined ? { includePredecessor: rv.includePredecessor } : {}),
    };
  }

  const roleBriefs: Record<string, readonly BriefPiece[]> = {};
  for (const rb of p.roleBriefs) {
    if (!ctx.roleNames.has(rb.role.name)) {
      fail(`${ppath}.roleBriefs`, `unknown role ${JSON.stringify(rb.role.name)}`);
    }
    roleBriefs[rb.role.name] = validateBriefPieces(
      rb.pieces,
      `${ppath}.roleBriefs.${rb.role.name}`,
    );
  }

  const acks: Record<string, SpecAckDecl> = {};
  for (const ov of p.acks) {
    const mk = registerMessage(ctx, ov.message, `${ppath}.acks.${ov.message.name}`);
    acks[mk] = lowerAck(ctx, ov.ack, `${ppath}.acks.${mk}`);
  }

  const bounds: Record<string, BoundDecl> = {};
  const childNames: string[] = [];
  const childSet = new Set<string>();
  const addChild = (name: string, path: string): void => {
    checkId(name, path);
    if (!childSet.has(name)) {
      childSet.add(name);
      childNames.push(name);
    }
  };
  for (const child of p.children) {
    addChild(child.name, `${ppath}.children`);
  }

  const seenSteps = new Set<string>();
  const loweredSteps: StepDecl[] = [];
  for (const [idx, s] of p.steps.entries()) {
    const spath = `${ppath}.steps[${String(idx)}]`;
    checkId(s.name, `${spath}.name`);
    if (seenSteps.has(s.name)) {
      fail(`${spath}.name`, `duplicate step ${JSON.stringify(s.name)}`);
    }
    seenSteps.add(s.name);
    if (!stateSet.has(s.from)) fail(`${spath}.from`, `unknown state ${JSON.stringify(s.from)}`);
    if (!stateSet.has(s.to)) fail(`${spath}.to`, `unknown state ${JSON.stringify(s.to)}`);

    const needs = s.needs.map((n, ni) =>
      lowerNeed(ctx, n, caseFields, slotNames, `${spath}.needs[${String(ni)}]`),
    );
    if (s.guide !== undefined) {
      validateTemplate(s.guide, caseFields, `${spath}.guide`);
    }
    const thenEffects = s.then.map((e, ei) => {
      if (e.kind === "open-child-effect" && e.under === undefined) {
        addChild(e.protocol.name, `${spath}.then[${String(ei)}].protocol`);
      }
      return lowerEffect(ctx, e, `${spath}.then[${String(ei)}]`);
    });

    let stepBound: StepBoundDecl | undefined;
    if (s.bound !== undefined) {
      if (s.bound.kind === "inline-bound") {
        stepBound = lowerBoundSpec(ctx, s.bound.spec, caseFields, `${spath}.bound`);
      } else {
        const bName = checkId(s.bound.name, `${spath}.bound`);
        const bDecl = lowerBoundSpec(ctx, s.bound.spec, caseFields, `${ppath}.bounds.${bName}`);
        const prev = bounds[bName];
        if (prev !== undefined && !stableEqual(prev, bDecl)) {
          fail(`${ppath}.bounds.${bName}`, `conflicting shared bound ${JSON.stringify(bName)}`);
        }
        bounds[bName] = bDecl;
        stepBound = { ref: bName };
      }
    }

    loweredSteps.push({
      name: s.name,
      from: s.from,
      to: s.to,
      needs,
      [THEN]: thenEffects,
      ...(stepBound !== undefined ? { bound: stepBound } : {}),
      ...(s.order !== undefined ? { order: s.order } : {}),
      ...(s.optional === true ? { optional: true } : {}),
      ...(s.guide !== undefined ? { guide: s.guide } : {}),
    });
  }

  const [firstStep, ...restSteps] = loweredSteps;
  if (firstStep === undefined) {
    fail(`${ppath}.steps`, "protocol must declare at least one step");
  }

  const withdraw =
    p.withdraw !== undefined
      ? lowerWithdraw(ctx, p.withdraw, stateSet, finalSet, caseFields, `${ppath}.withdraw`)
      : undefined;

  return {
    states: [...p.states],
    start: p.start,
    final: [...p.final],
    ...(standing.length > 0 ? { standing } : {}),
    ...(p.orderBy !== undefined ? { orderBy: p.orderBy } : {}),
    ...(Object.keys(slots).length > 0 ? { slots } : {}),
    data: data.dataName,
    ...(data.openDataName !== undefined ? { openData: data.openDataName } : {}),
    ...(data.engineManagedFields !== undefined
      ? { engineManagedFields: data.engineManagedFields }
      : {}),
    ...(p.predecessor !== undefined ? { predecessorField: p.predecessor.field } : {}),
    ...(p.predecessor?.protocol !== undefined
      ? {
          predecessorProtocol: checkId(p.predecessor.protocol.name, `${ppath}.predecessorProtocol`),
        }
      : {}),
    ...(Object.keys(roleViews).length > 0 ? { roleViews } : {}),
    ...(brief !== undefined ? { brief } : {}),
    ...(Object.keys(roleBriefs).length > 0 ? { roleBriefs } : {}),
    ...(display !== undefined ? { display } : {}),
    ...(p.guide !== undefined ? { guide: p.guide } : {}),
    children: childNames,
    ...(Object.keys(bounds).length > 0 ? { bounds } : {}),
    ...(Object.keys(acks).length > 0 ? { acks } : {}),
    ...(p.upcaster !== undefined
      ? { upcaster: checkUpcasterId(p.upcaster, `${ppath}.upcaster`) }
      : {}),
    steps: [firstStep, ...restSteps],
    ...(withdraw !== undefined ? { withdraw } : {}),
  };
}

function checkWithdrawArg(arg: ArgValue, argPath: string): void {
  if ("$answer" in arg) {
    fail(argPath, "withdraw.then does not allow $answer references");
  }
}

function rejectAnswerRefs(effect: EffectDecl, path: string): void {
  if (effect.kind === "record-data") {
    if ("fromAnswerField" in effect) {
      fail(`${path}.fromAnswerField`, "withdraw.then does not allow $answer references");
    }
    if ("value" in effect) checkWithdrawArg(effect.value, `${path}.value`);
    if ("valueMap" in effect) {
      for (const [k, v] of Object.entries(effect.valueMap)) {
        checkWithdrawArg(v, `${path}.valueMap.${k}`);
      }
    }
  } else if (effect.kind === "emit-message" && effect.payloadMap !== undefined) {
    for (const [k, v] of Object.entries(effect.payloadMap)) {
      checkWithdrawArg(v, `${path}.payloadMap.${k}`);
    }
  } else if (effect.kind === "call-action") {
    for (const [k, v] of Object.entries(effect.args)) checkWithdrawArg(v, `${path}.args.${k}`);
  }
}

function lowerWithdraw(
  ctx: CompileCtx,
  w: ProtocolWithdraw,
  stateSet: ReadonlySet<string>,
  finalSet: ReadonlySet<string>,
  caseFields: ReadonlySet<string>,
  wpath: string,
): WithdrawDecl {
  const seenRoles = new Set<string>();
  const roleNames: string[] = [];
  for (const [i, r] of w.roles.entries()) {
    if (r === undefined) {
      fail(`${wpath}.roles`, "withdraw roles must not be empty");
    }
    if (!ctx.roleNames.has(r.name)) {
      fail(`${wpath}.roles[${String(i)}]`, `unknown role ${JSON.stringify(r.name)}`);
    }
    if (seenRoles.has(r.name)) {
      fail(`${wpath}.roles[${String(i)}]`, `duplicate withdraw role ${JSON.stringify(r.name)}`);
    }
    seenRoles.add(r.name);
    roleNames.push(r.name);
  }
  const [firstRole, ...restRoles] = roleNames;
  if (firstRole === undefined) {
    fail(`${wpath}.roles`, "withdraw roles must not be empty");
  }
  let states: NonEmpty<string> | undefined;
  if (w.states !== undefined) {
    const seenStates = new Set<string>();
    const list: string[] = [];
    for (const [i, st] of w.states.entries()) {
      if (st === undefined) {
        fail(`${wpath}.states`, "withdraw states must not be empty when present");
      }
      const spath = `${wpath}.states[${String(i)}]`;
      if (!stateSet.has(st)) fail(spath, `unknown withdraw state ${JSON.stringify(st)}`);
      if (seenStates.has(st)) fail(spath, `duplicate withdraw state ${JSON.stringify(st)}`);
      if (finalSet.has(st)) fail(spath, `withdraw state ${JSON.stringify(st)} cannot be final`);
      seenStates.add(st);
      list.push(st);
    }
    const [firstState, ...restStates] = list;
    if (firstState === undefined) {
      fail(`${wpath}.states`, "withdraw states must not be empty when present");
    }
    states = [firstState, ...restStates];
  }
  if (w.guide !== undefined) {
    validateTemplate(w.guide, caseFields, `${wpath}.guide`);
  }
  const thenEffects = w.then.map((e, ei) => {
    const epath = `${wpath}.then[${String(ei)}]`;
    if (e.kind === "open-child-effect") {
      fail(epath, "withdraw.then does not allow open-child");
    }
    if (e.kind === "cancel-children-effect") {
      fail(epath, "withdraw.then does not allow cancel-children");
    }
    const lowered = lowerEffect(ctx, e, epath);
    rejectAnswerRefs(lowered, epath);
    return lowered;
  });
  return {
    roles: [firstRole, ...restRoles],
    ...(states !== undefined ? { states } : {}),
    [THEN]: thenEffects,
    ...(w.guide !== undefined ? { guide: w.guide } : {}),
  };
}

function lowerSectionArg(
  arg: SectionArgInput,
  caseFields: ReadonlySet<string>,
  path: string,
): SectionArgDecl {
  if (arg === "$case" || arg === "$parent") {
    return arg;
  }
  if (typeof arg === "object" && "kind" in arg && arg.kind === "field") {
    if (!caseFields.has(arg.name)) {
      fail(path, `unknown data field ${JSON.stringify(arg.name)}`);
    }
    return { $field: arg.name };
  }
  if (typeof arg === "object" && "$field" in arg && typeof arg.$field === "string") {
    if (arg.$field.length === 0 || !caseFields.has(arg.$field)) {
      fail(path, `unknown data field ${JSON.stringify(arg.$field)}`);
    }
    return { $field: arg.$field };
  }
  return fail(path, 'section arg must be "$case", "$parent", or { $field: "<name>" }');
}

function lowerDisplayFields(
  fields: readonly (string | { readonly kind: "field"; readonly name: string })[],
  caseFields: ReadonlySet<string>,
  path: string,
): readonly string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const [i, item] of fields.entries()) {
    const name = typeof item === "string" ? item : item.name;
    const fpath = `${path}[${String(i)}]`;
    if (seen.has(name)) {
      fail(fpath, `duplicate display field ${JSON.stringify(name)}`);
    }
    if (!caseFields.has(name)) {
      fail(fpath, `unknown data field ${JSON.stringify(name)}`);
    }
    seen.add(name);
    out.push(name);
  }
  return out;
}

function lowerDisplaySections(
  sections: readonly DisplaySectionInput[],
  caseFields: ReadonlySet<string>,
  path: string,
): readonly DisplaySectionDecl[] {
  return sections.map((sec, i) => {
    const spath = `${path}[${String(i)}]`;
    checkId(sec.view, `${spath}.view`);
    const args: Record<string, SectionArgDecl> = {};
    for (const [k, v] of Object.entries(sec.args ?? {})) {
      args[k] = lowerSectionArg(v, caseFields, `${spath}.args.${k}`);
    }
    let show: readonly string[] | undefined;
    if (sec.show !== undefined) {
      if (sec.show.length === 0 || sec.show.length > 4) {
        fail(`${spath}.show`, "section show must list between 1 and 4 columns");
      }
      const seen = new Set<string>();
      for (const [ci, col] of sec.show.entries()) {
        if (col.length === 0) fail(`${spath}.show[${String(ci)}]`, "column name must be non-empty");
        if (seen.has(col)) {
          fail(
            `${spath}.show[${String(ci)}]`,
            `duplicate section show column ${JSON.stringify(col)}`,
          );
        }
        seen.add(col);
      }
      show = [...sec.show];
    }
    const limit =
      sec.limit !== undefined ? checkPositiveInt(sec.limit, `${spath}.limit`) : undefined;
    return {
      view: sec.view,
      ...(Object.keys(args).length > 0 ? { args } : {}),
      ...(show !== undefined ? { show } : {}),
      ...(limit !== undefined ? { limit } : {}),
    };
  });
}

function lowerDisplay(
  display: ProtocolDisplay,
  caseFields: ReadonlySet<string>,
  path: string,
): DisplayDecl {
  if (display.title !== undefined) {
    validateTemplate(display.title, caseFields, `${path}.title`);
  }
  if (display.prompt !== undefined) {
    validateTemplate(display.prompt, caseFields, `${path}.prompt`);
  }
  if (display.link !== undefined) {
    validateTemplate(display.link, caseFields, `${path}.link`);
  }
  const fields =
    display.fields !== undefined
      ? lowerDisplayFields(display.fields, caseFields, `${path}.fields`)
      : undefined;
  const sections =
    display.sections !== undefined
      ? lowerDisplaySections(display.sections, caseFields, `${path}.sections`)
      : undefined;
  return {
    ...(display.title !== undefined ? { title: display.title } : {}),
    ...(display.prompt !== undefined ? { prompt: display.prompt } : {}),
    ...(display.link !== undefined ? { link: display.link } : {}),
    ...(fields !== undefined ? { fields } : {}),
    ...(sections !== undefined ? { sections } : {}),
  };
}

function isBriefPieceArray(
  brief: readonly BriefPiece[] | RoleBriefMap,
): brief is readonly BriefPiece[] {
  return Array.isArray(brief);
}

function lowerRoleBriefMap(
  ctx: CompileCtx,
  protocols: Readonly<Record<string, ProtocolDecl>>,
  brief: RoleBriefMap,
  path: string,
): RoleBriefMapDecl {
  const out: Record<string, RoleProtocolBriefDecl> = {};
  for (const [pname, pbrief] of Object.entries(brief)) {
    const ppath = `${path}.${pname}`;
    const proto = protocols[pname];
    if (proto === undefined) {
      fail(ppath, `unknown protocol ${JSON.stringify(pname)}`);
    }
    const caseFields = schemaFieldSet(ctx, proto.data);
    const fields =
      pbrief.fields !== undefined
        ? lowerDisplayFields(pbrief.fields, caseFields, `${ppath}.fields`)
        : undefined;
    const sections =
      pbrief.sections !== undefined
        ? lowerDisplaySections(pbrief.sections, caseFields, `${ppath}.sections`)
        : undefined;
    out[pname] = {
      ...(fields !== undefined ? { fields } : {}),
      ...(sections !== undefined ? { sections } : {}),
    };
  }
  return out;
}

function isEvidenceBlankCode(code: number): boolean {
  return (
    (code >= 0x0009 && code <= 0x000d) ||
    code === 0x0020 ||
    code === 0x0085 ||
    code === 0x00a0 ||
    code === 0x1680 ||
    (code >= 0x2000 && code <= 0x200a) ||
    code === 0x2028 ||
    code === 0x2029 ||
    code === 0x202f ||
    code === 0x205f ||
    code === 0x3000
  );
}

function trimEvidenceBlank(s: string): string {
  let start = 0;
  let end = s.length;
  while (start < end && isEvidenceBlankCode(s.charCodeAt(start))) start += 1;
  while (end > start && isEvidenceBlankCode(s.charCodeAt(end - 1))) end -= 1;
  return s.slice(start, end);
}

function isEvidenceBlank(s: string): boolean {
  return trimEvidenceBlank(s).length === 0;
}

function checkUpcasterId(id: string, path: string): string {
  if (!isValidUpcasterId(id)) {
    fail(path, `upcaster id ${JSON.stringify(id)} must be <installation>/upcaster/<name>/<v>`);
  }
  return id;
}

function lowerProcessGrant(g: ProcessGrantDecl, path: string): ProcessGrantDecl {
  if (g.executable.length === 0 || g.executable.trim() !== g.executable) {
    fail(`${path}.executable`, "executable must be non-empty trimmed text");
  }
  if (g.args !== undefined && g.argsPrefix !== undefined) {
    fail(path, "process grant cannot specify both args and argsPrefix");
  }
  return {
    executable: g.executable,
    ...(g.args !== undefined ? { args: [...g.args] } : {}),
    ...(g.argsPrefix !== undefined ? { argsPrefix: [...g.argsPrefix] } : {}),
  };
}

function lowerRootGrant(g: RootGrantDecl, path: string): RootGrantDecl {
  if (
    g.root.length === 0 ||
    g.root.trim() !== g.root ||
    g.root.split("/").includes("..") ||
    g.root.startsWith("/") ||
    g.root === "config" ||
    g.root === "artifacts"
  ) {
    fail(
      `${path}.root`,
      "a granted root must be a relative path under the installation's state directory, without '..' segments, and not the reserved names 'config' or 'artifacts'",
    );
  }
  return { root: g.root };
}

const HTTP_METHODS: ReadonlySet<string> = new Set<HttpMethod>([
  "GET",
  "POST",
  "PUT",
  "PATCH",
  "DELETE",
  "HEAD",
]);

const ENV_SECRET_REF_RE = /^env:[A-Za-z_][A-Za-z0-9_]*$/;
const GITHUB_TOKEN_SECRET_REF = "github:token";
const GITHUB_API_AUTHORITY = "api.github.com";

function lowerNetworkGrant(
  g: NetworkGrantDecl,
  path: string,
  grantee: string,
  githubTokenOwners: ReadonlySet<string>,
): NetworkGrantDecl {
  if (g.scheme !== undefined && g.scheme !== "http" && g.scheme !== "https") {
    fail(`${path}.scheme`, `unsupported network scheme ${JSON.stringify(g.scheme)}`);
  }
  if (
    g.authority.length === 0 ||
    g.authority.trim() !== g.authority ||
    /[/?#@\\\s]/.test(g.authority)
  ) {
    fail(`${path}.authority`, `invalid network authority ${JSON.stringify(g.authority)}`);
  }
  if (g.methods !== undefined) {
    for (let i = 0; i < g.methods.length; i += 1) {
      const m = g.methods[i];
      if (m === undefined || !HTTP_METHODS.has(m)) {
        fail(`${path}.methods[${i}]`, `unsupported HTTP method ${JSON.stringify(m)}`);
      }
    }
  }
  if (g.pathPrefixes !== undefined) {
    for (let i = 0; i < g.pathPrefixes.length; i += 1) {
      const p = g.pathPrefixes[i];
      if (p === undefined || !p.startsWith("/") || p.split("/").includes("..")) {
        fail(`${path}.pathPrefixes[${i}]`, `invalid path prefix ${JSON.stringify(p)}`);
      }
    }
  }
  if (g.secrets !== undefined) {
    const scheme = g.scheme ?? "https";
    for (let i = 0; i < g.secrets.length; i += 1) {
      const s = g.secrets[i];
      if (s === GITHUB_TOKEN_SECRET_REF) {
        if (scheme !== "https" || g.authority.toLowerCase() !== GITHUB_API_AUTHORITY) {
          fail(
            `${path}.secrets[${i}]`,
            `secret reference "${GITHUB_TOKEN_SECRET_REF}" is only allowed for https://${GITHUB_API_AUTHORITY}`,
          );
        }
        if (!githubTokenOwners.has(grantee)) {
          fail(
            `${path}.secrets[${i}]`,
            `secret reference "${GITHUB_TOKEN_SECRET_REF}" requires grantee ${JSON.stringify(grantee)} to own at least one declared observer or action`,
          );
        }
      } else if (s === undefined || !ENV_SECRET_REF_RE.test(s)) {
        fail(
          `${path}.secrets[${i}]`,
          `invalid secret reference ${JSON.stringify(s)}: expected "env:NAME" or "${GITHUB_TOKEN_SECRET_REF}"`,
        );
      }
    }
  }
  return {
    ...(g.scheme !== undefined ? { scheme: g.scheme } : {}),
    authority: g.authority,
    ...(g.methods !== undefined ? { methods: g.methods } : {}),
    ...(g.pathPrefixes !== undefined ? { pathPrefixes: g.pathPrefixes } : {}),
    ...(g.secrets !== undefined ? { secrets: g.secrets } : {}),
  };
}

function lowerGitGrant(g: GitGrantDecl, path: string): GitGrantDecl {
  if (g.repos !== undefined) {
    for (let i = 0; i < g.repos.length; i += 1) {
      const r = g.repos[i];
      if (r === undefined || r.length === 0 || /\s/.test(r)) {
        fail(`${path}.repos[${i}]`, `invalid git repo ${JSON.stringify(r)}`);
      }
    }
  }
  if (g.pushBranches !== undefined) {
    for (let i = 0; i < g.pushBranches.length; i += 1) {
      const b = g.pushBranches[i];
      if (
        b === undefined ||
        b.length === 0 ||
        b.startsWith("-") ||
        b.startsWith("+") ||
        /\s/.test(b)
      ) {
        fail(`${path}.pushBranches[${i}]`, `invalid git branch ${JSON.stringify(b)}`);
      }
    }
  }
  return {
    ...(g.repos !== undefined ? { repos: [...g.repos] } : {}),
    ...(g.pushBranches !== undefined ? { pushBranches: [...g.pushBranches] } : {}),
  };
}

function lowerFilesGrants(
  files: readonly FilesGrantDecl[],
  declaredRoots: ReadonlySet<string>,
  path: string,
): readonly FilesGrantDecl[] {
  const seen = new Set<string>();
  return files.map((item, i) => {
    const entryPath = `${path}.files[${i}]`;
    if (item.mode !== undefined && item.mode !== "read" && item.mode !== "read-write") {
      fail(
        `${entryPath}.mode`,
        `unsupported files grant mode ${JSON.stringify(item.mode)}: expected "read" or "read-write"`,
      );
    }
    const effectiveMode = item.mode ?? "read-write";
    if (item.root === "config") {
      if (effectiveMode !== "read") {
        fail(`${entryPath}.mode`, 'files grant on root "config" only allows mode "read"');
      }
    } else if (item.root.split("/").every((seg) => seg === "" || seg === ".")) {
      fail(
        `${entryPath}.root`,
        `files grant root ${JSON.stringify(item.root)} must name a subdirectory under ${path}.roots`,
      );
    } else if (!declaredRoots.has(item.root)) {
      fail(
        `${entryPath}.root`,
        `files grant root ${JSON.stringify(item.root)} must be "config" or declared in ${path}.roots`,
      );
    }
    if (seen.has(item.root)) {
      fail(`${entryPath}.root`, `duplicate files grant for root ${JSON.stringify(item.root)}`);
    }
    seen.add(item.root);
    return {
      root: item.root,
      ...(item.mode !== undefined ? { mode: item.mode } : {}),
    };
  });
}

function lowerInstanceGrants(instances: readonly string[], path: string): readonly string[] {
  return instances.map((entry, i) => {
    const valid = entry === "*" || ID_RE.test(entry);
    if (!valid) {
      fail(
        `${path}.instances[${i}]`,
        `invalid instance grant ${JSON.stringify(entry)}: expected "*" or canonical installation id matching ^[a-z][a-z0-9-]*$`,
      );
    }
    return entry;
  });
}

function collectGithubTokenOwners(ctx: CompileCtx): ReadonlySet<string> {
  const owners = new Set<string>();
  const addOwner = (id: string): void => {
    const slash = id.indexOf("/");
    if (slash > 0) owners.add(id.slice(0, slash));
  };
  for (const chk of Object.values(ctx.checks)) {
    if (chk.observe !== undefined) addOwner(chk.observe.observer);
  }
  for (const actionId of Object.keys(ctx.actions)) {
    addOwner(actionId);
  }
  return owners;
}

function lowerGranteeGrants(
  g: GranteeGrantsDecl,
  path: string,
  grantee: string,
  githubTokenOwners: ReadonlySet<string>,
): GranteeGrantsDecl {
  const roots =
    g.roots !== undefined
      ? g.roots.map((item, i) => lowerRootGrant(item, `${path}.roots[${i}]`))
      : undefined;
  const declaredRoots = new Set((roots ?? []).map((r) => r.root));
  return {
    ...(g.process !== undefined
      ? { process: g.process.map((item, i) => lowerProcessGrant(item, `${path}.process[${i}]`)) }
      : {}),
    ...(roots !== undefined ? { roots } : {}),
    ...(g.files !== undefined && g.files.length > 0
      ? { files: lowerFilesGrants(g.files, declaredRoots, path) }
      : {}),
    ...(g.network !== undefined
      ? {
          network: g.network.map((item, i) =>
            lowerNetworkGrant(item, `${path}.network[${i}]`, grantee, githubTokenOwners),
          ),
        }
      : {}),
    ...(g.clock !== undefined ? { clock: g.clock } : {}),
    ...(g.read !== undefined ? { read: g.read } : {}),
    ...(g.instances !== undefined && g.instances.length > 0
      ? { instances: lowerInstanceGrants(g.instances, path) }
      : {}),
    ...(g.git !== undefined ? { git: lowerGitGrant(g.git, `${path}.git`) } : {}),
  };
}

function lowerRoster(
  roster: RosterInput,
  declaredSlots: ReadonlySet<string>,
  githubTokenOwners: ReadonlySet<string>,
): RosterDecl {
  const seating: Record<string, SeatBindingDecl> = {};
  for (const [k, v] of Object.entries(roster.seating)) {
    checkId(k, `roster.seating.${k}`);
    if (v.provider.length === 0 || v.model.length === 0) {
      fail(`roster.seating.${k}`, "provider and model must be non-empty");
    }
    seating[k] = v;
  }
  const bindings: Record<string, RoleBindingDecl> = {};
  for (const [k, v] of Object.entries(roster.bindings ?? {})) {
    if (v !== undefined) bindings[checkId(k, `roster.bindings.${k}`)] = v;
  }
  const caps: Record<string, number> = {};
  for (const [k, v] of Object.entries(roster.caps)) {
    if (!Number.isFinite(v) || v <= 0 || v > 1) {
      fail(`roster.caps.${k}`, `cap must be in (0, 1], got ${String(v)}`);
    }
    caps[k] = v;
  }
  if (roster.spendCapUsd !== undefined) {
    if (!Number.isFinite(roster.spendCapUsd) || roster.spendCapUsd <= 0) {
      fail("roster.spendCapUsd", `spendCapUsd must be > 0, got ${String(roster.spendCapUsd)}`);
    }
  }
  const grants: Record<string, GranteeGrantsDecl> = {};
  if (roster.grants !== undefined) {
    for (const [k, v] of Object.entries(roster.grants)) {
      if (!NS_OR_ID_RE.test(k)) {
        fail(`roster.grants.${k}`, `invalid grantee id ${JSON.stringify(k)}`);
      }
      grants[k] = lowerGranteeGrants(v, `roster.grants.${k}`, k, githubTokenOwners);
    }
  }
  const slots: Record<string, NonNullable<RosterDecl["slots"]>[string]> = {};
  if (roster.slots !== undefined) {
    for (const [k, v] of Object.entries(roster.slots)) {
      checkId(k, `roster.slots.${k}`);
      if (!declaredSlots.has(k)) {
        fail(`roster.slots.${k}`, `unknown slot ${JSON.stringify(k)}`);
      }
      const path = `roster.slots.${k}`;
      if (typeof v === "number") slots[k] = checkPositiveInt(v, path);
      else {
        const limit = checkPositiveInt(v.limit, path + ".limit");
        if (!Number.isSafeInteger(v.reserved) || v.reserved < 0 || v.reserved > limit)
          fail(path + ".reserved", "expected an integer from zero through the slot limit");
        slots[k] = { limit, reserved: v.reserved };
      }
    }
  }
  return {
    seating,
    ...(roster.bindings !== undefined ? { bindings } : {}),
    caps,
    ...(roster.spendCapUsd !== undefined ? { spendCapUsd: roster.spendCapUsd } : {}),
    grants,
    ...(Object.keys(slots).length > 0 ? { slots } : {}),
  };
}

export function compile(inst: Installation): TelarSpecV1 {
  checkId(inst.name, "name");
  if (inst.protocols.length === 0) {
    fail("protocols", "installation must declare at least one protocol");
  }

  const roles: Record<string, RoleDecl> = {};
  const roleNames = new Set<string>();
  for (const r of inst.roles) {
    checkId(r.name, `roles.${r.name}`);
    if (roleNames.has(r.name)) fail(`roles.${r.name}`, `duplicate role ${JSON.stringify(r.name)}`);
    roleNames.add(r.name);
    if (r.seatLabels !== undefined) {
      for (const [lk, lvs] of Object.entries(r.seatLabels)) {
        checkId(lk, `roles.${r.name}.seatLabels.${lk}`);
        const seen = new Set<string>();
        for (const lv of lvs) {
          checkId(lv, `roles.${r.name}.seatLabels.${lk}`);
          if (seen.has(lv)) {
            fail(`roles.${r.name}.seatLabels.${lk}`, `duplicate seat label ${JSON.stringify(lv)}`);
          }
          seen.add(lv);
        }
      }
    }
    if (r.guide !== undefined) {
      validateTemplate(r.guide, EMPTY_FIELDS, `roles.${r.name}.guide`);
    }
    const roleBrief =
      r.brief !== undefined && Array.isArray(r.brief)
        ? validateBriefPieces(r.brief, `roles.${r.name}.brief`)
        : undefined;
    roles[r.name] = {
      view: r.view,
      ...(r.includePredecessor !== undefined ? { includePredecessor: r.includePredecessor } : {}),
      ...(r.seatLabels !== undefined ? { seatLabels: r.seatLabels } : {}),
      ...(r.guide !== undefined ? { guide: r.guide } : {}),
      ...(roleBrief !== undefined ? { brief: roleBrief } : {}),
    };
  }

  const classNames = new Set<string>();
  for (const cls of inst.classes) {
    checkId(cls.name, `classes.${cls.name}`);
    if (classNames.has(cls.name)) {
      fail(`classes.${cls.name}`, `duplicate class ${JSON.stringify(cls.name)}`);
    }
    classNames.add(cls.name);
  }

  const protocolNames = new Set<string>();
  for (const p of inst.protocols) {
    checkId(p.name, `protocols.${p.name}`);
    if (protocolNames.has(p.name)) {
      fail(`protocols.${p.name}`, `duplicate protocol ${JSON.stringify(p.name)}`);
    }
    protocolNames.add(p.name);
  }
  if (!protocolNames.has(inst.root.name)) {
    fail("root", `unknown root protocol ${JSON.stringify(inst.root.name)}`);
  }

  const ctx: CompileCtx = {
    schemas: {},
    checks: {},
    actions: {},
    messages: {},
    roleNames,
    classNames,
    protocolNames,
    visitedContracts: new Set<string>(),
  };

  const classes: Record<string, ClassDecl> = {};
  for (const cls of inst.classes) {
    const [firstAuth, ...restAuth] = cls.authorized;
    for (const r of cls.authorized) {
      if (!roleNames.has(r.name)) {
        fail(`classes.${cls.name}.authorizedRoles`, `unknown role ${JSON.stringify(r.name)}`);
      }
    }
    const delegated = cls.delegatedWhenAway?.map((d, idx) => {
      if (!roleNames.has(d.role.name)) {
        fail(
          `classes.${cls.name}.delegatedWhenAway[${String(idx)}].role`,
          `unknown role ${JSON.stringify(d.role.name)}`,
        );
      }
      if (!roleNames.has(d.for.name)) {
        fail(
          `classes.${cls.name}.delegatedWhenAway[${String(idx)}].forRole`,
          `unknown role ${JSON.stringify(d.for.name)}`,
        );
      }
      return { role: d.role.name, forRole: d.for.name };
    });
    const authorizedRoleNames = new Set(cls.authorized.map((r) => r.name));
    const seenEvidenceRoles = new Set<string>();
    const delegatedWithEvidence =
      cls.delegatedWithEvidence !== undefined && cls.delegatedWithEvidence.length > 0
        ? cls.delegatedWithEvidence.map((d, idx): EvidenceDelegationDecl => {
            const base = `classes.${cls.name}.delegatedWithEvidence[${String(idx)}]`;
            if (!roleNames.has(d.role.name)) {
              fail(`${base}.role`, `unknown role ${JSON.stringify(d.role.name)}`);
            }
            if (!roleNames.has(d.for.name)) {
              fail(`${base}.forRole`, `unknown role ${JSON.stringify(d.for.name)}`);
            }
            if (seenEvidenceRoles.has(d.role.name)) {
              fail(
                `${base}.role`,
                `duplicate delegatedWithEvidence entry for role ${JSON.stringify(d.role.name)}`,
              );
            }
            seenEvidenceRoles.add(d.role.name);
            if (d.role.name === d.for.name) {
              fail(`${base}.forRole`, "delegation role and forRole must differ");
            }
            if (!authorizedRoleNames.has(d.for.name)) {
              fail(
                `${base}.forRole`,
                `forRole ${JSON.stringify(d.for.name)} must be listed in authorizedRoles`,
              );
            }
            if (
              isEvidenceBlank(d.field) ||
              d.field
                .split(/[./]/)
                .some((seg) => isEvidenceBlank(seg) || trimEvidenceBlank(seg) !== seg)
            ) {
              fail(`${base}.field`, `invalid evidence field path ${JSON.stringify(d.field)}`);
            }
            const [firstKind, ...restKinds] = d.kinds;
            const seenKinds = new Set<string>();
            for (const [kIdx, kind] of d.kinds.entries()) {
              if (isEvidenceBlank(kind)) {
                fail(`${base}.kinds[${String(kIdx)}]`, "evidence kind must not be empty");
              }
              if (seenKinds.has(kind)) {
                fail(
                  `${base}.kinds[${String(kIdx)}]`,
                  `duplicate evidence kind ${JSON.stringify(kind)}`,
                );
              }
              seenKinds.add(kind);
            }
            return {
              role: d.role.name,
              forRole: d.for.name,
              field: d.field,
              kinds: [firstKind, ...restKinds],
            };
          })
        : undefined;
    const requires = cls.requires.map((c, idx) =>
      registerCheck(ctx, c, `classes.${cls.name}.requires[${String(idx)}]`),
    );
    if (cls.guide !== undefined) {
      validateTemplate(cls.guide, EMPTY_FIELDS, `classes.${cls.name}.guide`);
    }
    classes[cls.name] = {
      authorizedRoles: [firstAuth.name, ...restAuth.map((r) => r.name)],
      ...(delegated !== undefined ? { delegatedWhenAway: delegated } : {}),
      ...(delegatedWithEvidence !== undefined ? { delegatedWithEvidence } : {}),
      requires,
      admitsImpossible: cls.admitsImpossible,
      ...(cls.guide !== undefined ? { guide: cls.guide } : {}),
    };
  }

  for (const c of inst.checks) registerCheck(ctx, c, `checks.${c.id}`);
  for (const a of inst.actions) registerAction(ctx, a, `actions.${a.id}`);
  for (const m of inst.messages) registerMessage(ctx, m, `messages.${m.name}`);

  const protocols: Record<string, ProtocolDecl> = {};
  const declaredSlots = new Set<string>();
  for (const p of inst.protocols) {
    const lowered = lowerProtocol(ctx, p);
    protocols[p.name] = lowered;
    for (const slotName of Object.keys(lowered.slots ?? {})) {
      declaredSlots.add(slotName);
    }
  }
  for (const r of inst.roles) {
    if (r.brief !== undefined && !isBriefPieceArray(r.brief)) {
      const existing = roles[r.name];
      if (existing !== undefined) {
        roles[r.name] = {
          ...existing,
          brief: lowerRoleBriefMap(ctx, protocols, r.brief, `roles.${r.name}.brief`),
        };
      }
    }
  }

  const roster = lowerRoster(inst.roster, declaredSlots, collectGithubTokenOwners(ctx));
  let hooks: HooksDecl | undefined;
  if (inst.hooks?.send !== undefined) {
    hooks = { send: checkNsId(inst.hooks.send, "hooks.send") };
  }
  const rules = lowerRules(inst.rules);

  return {
    format: "telar.spec/1",
    ...(inst.profile !== undefined ? { profile: inst.profile } : {}),
    name: inst.name,
    schemas: ctx.schemas,
    classes,
    roles,
    checks: ctx.checks,
    actions: ctx.actions,
    messages: ctx.messages,
    root: inst.root.name,
    protocols,
    roster,
    ...(hooks !== undefined ? { hooks } : {}),
    ...(rules !== undefined ? { rules } : {}),
  };
}

function lowerRules(raw: JsonObject | undefined): JsonObject | undefined {
  if (raw === undefined) return undefined;
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    fail("rules", "rules must be a JSON object");
  }
  const out: Record<string, JsonValue> = {};
  try {
    for (const [key, value] of Object.entries(raw)) {
      if (value === undefined) continue;
      out[key] = assertJsonValue(value, `rules.${key}`);
    }
  } catch (err) {
    fail("rules", err instanceof Error ? err.message : String(err));
  }
  return out;
}
