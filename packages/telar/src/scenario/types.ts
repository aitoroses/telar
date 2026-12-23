import type { Evidence } from "../evidence.js";
import type { RunnerReport } from "../runner.js";
import type { Installation, JsonObject, NonEmpty, TelarSpecV1 } from "../spec.js";

type Rec<V = unknown> = Readonly<Record<string, V>>;
type StrRec = Record<string, string>;
type PRec<K extends string, V> = Readonly<Partial<Record<K, V>>>;

export interface ScenarioIssue {
  readonly path: string;
  readonly message: string;
}

export class ScenarioCompileError extends Error {
  override readonly name: string = "ScenarioCompileError";
  readonly path: string;
  readonly issues: NonEmpty<ScenarioIssue>;

  constructor(path: string, message: string, issues?: NonEmpty<ScenarioIssue>) {
    super(`${path}: ${message}`);
    this.path = path;
    this.issues = issues ?? [{ path, message }];
  }
}

export interface NamedProtocolRef<P extends string = string> {
  readonly kind: "protocol" | "protocol-ref";
  readonly name: P;
}

export type ProtocolInput<P extends string = string> = P | NamedProtocolRef<P>;

export interface NamedRoleRef<R extends string = string> {
  readonly kind: "role";
  readonly name: R;
}

export type RoleInput<R extends string = string> = R | NamedRoleRef<R>;

export interface NamedMessageRef<M extends string = string> {
  readonly kind: "message-kind";
  readonly name: M;
}

export type MessageKindInput<M extends string = string> = M | NamedMessageRef<M>;

export interface NamedCheckRef<Id extends string = string> {
  readonly kind: "check";
  readonly id: Id;
}

export type CheckInput<Id extends string = string> = Id | NamedCheckRef<Id>;

export interface NamedContractRef<N extends string = string> {
  readonly kind: "contract";
  readonly name: N;
}

export type ShapeInput<N extends string = string> = N | NamedContractRef<N>;

export type SpecInput = string | TelarSpecV1 | Installation;
export type ConfigInput = string | JsonObject;

declare const EMPTY_BINDINGS: unique symbol;
export type EmptyBindings = { readonly [EMPTY_BINDINGS]?: never };

type IsUnion<T, U = T> = T extends unknown ? ([U] extends [T] ? false : true) : never;

type IsSingleLiteral<S extends string> = [S] extends [never]
  ? false
  : {} extends Record<S, true>
    ? false
    : IsUnion<S> extends true
      ? false
      : true;

type IsValidAlias<S extends string> = S extends `$${infer R}`
  ? R extends "" | `$${string}`
    ? false
    : true
  : false;

type AllValidAliases<K extends string> = [K] extends [never]
  ? false
  : false extends (K extends unknown ? IsValidAlias<K> : never)
    ? false
    : true;

export type LiteralAlias<A extends string, Existing extends string = never> =
  IsSingleLiteral<A> extends true
    ? IsValidAlias<A> extends true
      ? A extends Existing
        ? never
        : A
      : never
    : never;

type RequiredLiteralKeys<T> = {
  [K in keyof T]-?: K extends string
    ? {} extends Pick<T, K>
      ? never
      : {} extends Record<K, true>
        ? never
        : K
    : never;
}[keyof T];

type HasNonLiteralOrOptionalKey<T> = [Exclude<keyof T, RequiredLiteralKeys<T>>] extends [never]
  ? false
  : true;

type ProtocolNameOf<T> = T extends NamedProtocolRef<infer P> ? P : T extends string ? T : never;
type RoleNameOf<T> = T extends NamedRoleRef<infer R> ? R : T extends string ? T : never;
type MessageNameOf<T> = T extends NamedMessageRef<infer M> ? M : T extends string ? T : never;

export type AllAliases<C extends StrRec, S extends StrRec, M extends StrRec = EmptyBindings> =
  | (keyof C & string)
  | (keyof S & string)
  | (keyof M & string);

export interface CaseBindingDescriptor<C extends StrRec = StrRec, P extends string = string> {
  readonly kind: "case";
  readonly protocol: ProtocolInput<P>;
  readonly parent?: (keyof C & string) | undefined;
  readonly forRole?: RoleInput | undefined;
  readonly scope?: string | undefined;
  readonly index?: number | undefined;
}

export interface SeatBindingDescriptor<C extends StrRec = StrRec, R extends string = string> {
  readonly kind: "seat";
  readonly role: RoleInput<R>;
  readonly case?: (keyof C & string) | undefined;
  readonly scope?: string | undefined;
  readonly index?: number | undefined;
}

export interface MessageBindingDescriptor<C extends StrRec = StrRec, MK extends string = string> {
  readonly kind: "message";
  readonly messageKind: MessageKindInput<MK>;
  readonly case?: (keyof C & string) | undefined;
  readonly index?: number | undefined;
}

export type StepBindingDescriptor<C extends StrRec = StrRec> =
  | CaseBindingDescriptor<C>
  | SeatBindingDescriptor<C>
  | MessageBindingDescriptor<C>;

export type StepBindMap<C extends StrRec = StrRec> = Rec<StepBindingDescriptor<C>>;

export type LiteralBindMap<
  Cases extends StrRec,
  Bind extends StepBindMap<Cases>,
  Seats extends StrRec = EmptyBindings,
  Messages extends StrRec = EmptyBindings,
> =
  HasNonLiteralOrOptionalKey<Bind> extends true
    ? never
    : AllValidAliases<RequiredLiteralKeys<Bind>> extends false
      ? never
      : [Extract<RequiredLiteralKeys<Bind>, AllAliases<Cases, Seats, Messages>>] extends [never]
        ? Bind
        : never;

export type BoundCasesFrom<Bind extends Rec<{ readonly kind: string }>> = {
  readonly [
    K in RequiredLiteralKeys<Bind> as Bind[K] extends { readonly kind: "case" } ? K : never
  ]: Bind[K] extends { readonly kind: "case"; readonly protocol: infer P }
    ? ProtocolNameOf<P>
    : never;
};

export type BoundSeatsFrom<Bind extends Rec<{ readonly kind: string }>> = {
  readonly [
    K in RequiredLiteralKeys<Bind> as Bind[K] extends { readonly kind: "seat" } ? K : never
  ]: Bind[K] extends { readonly kind: "seat"; readonly role: infer R } ? RoleNameOf<R> : never;
};

export type BoundMessagesFrom<Bind extends Rec<{ readonly kind: string }>> = {
  readonly [
    K in RequiredLiteralKeys<Bind> as Bind[K] extends { readonly kind: "message" } ? K : never
  ]: Bind[K] extends { readonly kind: "message"; readonly messageKind: infer MK }
    ? MessageNameOf<MK>
    : never;
};

export interface CheckStub {
  readonly default?: boolean | undefined;
  readonly byArgs?:
    | readonly {
        readonly match: Rec;
        readonly ok: boolean;
        readonly hint?: string | undefined;
      }[]
    | undefined;
}

export interface ActionStub {
  readonly returns?: Rec | undefined;
  readonly returnsSequence?: readonly Rec[] | undefined;
  readonly byArgs?: readonly { readonly match: Rec; readonly returns: Rec }[] | undefined;
}

export interface NetworkStub {
  readonly scheme?: "http" | "https" | undefined;
  readonly authority?: string | undefined;
  readonly method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD";
  readonly path: string;
  readonly status: number;
  readonly body: unknown;
}

/** A process stub: answers `powers.process` for the installation's pieces in a scenario (ADR 0045 point 6). */
export interface ProcessStub {
  readonly executable: string;
  readonly args?: readonly string[] | undefined;
  readonly stdin?: string | undefined;
  readonly exitCode?: number | undefined;
  readonly stdout: string;
  readonly stderr?: string | undefined;
}

export interface ScriptedSeatReply {
  readonly onCase?: string | undefined;
  readonly onShape?: ShapeInput | undefined;
  readonly payload: Rec;
}

export interface WorldConfig {
  readonly clockStart?: string | undefined;
  readonly checks?: Rec<CheckStub> | undefined;
  readonly actions?: Rec<ActionStub> | undefined;
  readonly network?: readonly NetworkStub[] | undefined;
  /** When present, awaited checks run the installation's observers after each step, under these stubs. */
  readonly process?: readonly ProcessStub[] | undefined;
  readonly seats?: Rec<readonly ScriptedSeatReply[]> | undefined;
  readonly extensions?: Rec | undefined;
}

export type CasePhase = "open" | "final-pending-effects" | "closed" | "cancelled";
export type DebtReason = "bound-reached";

export interface FieldProblemExpect {
  readonly path: string;
  readonly code: string;
  readonly fix?: string | undefined;
}

export interface ResultExpect {
  readonly ok?: boolean | undefined;
  readonly code?: string | undefined;
  readonly reasonContains?: string | undefined;
  readonly fields?: readonly FieldProblemExpect[] | undefined;
}

export interface FieldInstructionExpect {
  readonly path: string;
  readonly description?: string | undefined;
  readonly kind?: string | undefined;
  readonly required?: boolean | undefined;
  readonly audience?: "person" | "agent" | undefined;
}

export interface DebtExpect<M extends string = string> {
  readonly message?: M | undefined;
  readonly shape: ShapeInput;
  readonly scope?: string | undefined;
  readonly variants?: readonly string[] | undefined;
  readonly reason?: DebtReason | undefined;
  readonly instructions?:
    | { readonly fields?: readonly FieldInstructionExpect[] | undefined }
    | undefined;
}

export type RoleDebtExpect<M extends string = string> = DebtExpect<M> | readonly DebtExpect<M>[];

export interface SeatDebtExpect<C extends string = string> {
  readonly case: C;
  readonly shape: ShapeInput;
  readonly reason?: DebtReason | undefined;
}

export interface ViewExpect<C extends string = string> {
  readonly visibleCases?: readonly C[] | undefined;
  readonly hiddenCases?: readonly C[] | undefined;
  readonly caseData?: PRec<C, Rec> | undefined;
  readonly guides?: PRec<C, readonly string[]> | undefined;
}

export interface TrailMatcher<C extends string = string, S extends string = string> {
  readonly kind?: string | undefined;
  readonly case?: C | undefined;
  readonly seat?: S | undefined;
  readonly parent?: C | undefined;
  readonly child?: C | undefined;
  readonly [key: string]: unknown;
}

export interface CountExpect<C extends string = string, S extends string = string> {
  readonly match: TrailMatcher<C, S>;
  readonly equals: number;
}

export interface TrailExpect<C extends string = string, S extends string = string> {
  readonly scope?: "step" | "all" | undefined;
  readonly contains?: readonly TrailMatcher<C, S>[] | undefined;
  readonly sequence?: readonly TrailMatcher<C, S>[] | undefined;
  readonly counts?: readonly CountExpect<C, S>[] | undefined;
  readonly absent?: readonly TrailMatcher<C, S>[] | undefined;
}

export interface WorldExpect {
  readonly awaitedChecks?:
    | readonly { readonly check: CheckInput; readonly args: Rec }[]
    | undefined;
  readonly calls?: Omit<TrailExpect, "sequence"> | undefined;
}

export interface StepExpect<
  C extends StrRec = StrRec,
  S extends StrRec = StrRec,
  M extends StrRec = EmptyBindings,
> {
  readonly result?: ResultExpect | undefined;
  readonly states?: PRec<keyof C & string, string> | undefined;
  readonly phases?: PRec<keyof C & string, CasePhase> | undefined;
  readonly data?: PRec<keyof C & string, Rec> | undefined;
  readonly debts?: PRec<keyof C & string, Rec<RoleDebtExpect<keyof M & string>>> | undefined;
  readonly seatDebts?:
    | PRec<keyof S & string, readonly SeatDebtExpect<keyof C & string>[]>
    | undefined;
  readonly views?: PRec<keyof S & string, ViewExpect<keyof C & string>> | undefined;
  readonly trail?: TrailExpect<keyof C & string, keyof S & string> | undefined;
  readonly world?: WorldExpect | undefined;
  readonly extensions?: Rec | undefined;
}

type ExactKeyMap<M, Allowed extends string> = [Exclude<keyof M & string, Allowed>] extends [never]
  ? M
  : { readonly [K in keyof M]: K extends Allowed ? M[K] : never };

type CheckEmbeddedAlias<V, Allowed extends string> = V extends `$${string}`
  ? V extends Allowed
    ? V
    : Allowed
  : V extends readonly (infer E)[]
    ? readonly CheckEmbeddedAlias<E, Allowed>[]
    : V extends Rec
      ? {
          readonly [K in keyof V]: K extends "$absent" | "$contains"
            ? V[K]
            : CheckEmbeddedAlias<V[K], Allowed>;
        }
      : V;

type ExactViews<Views, CK extends string, SK extends string> = {
  readonly [K in keyof Views]: K extends SK
    ? Views[K] extends { readonly caseData?: infer CD }
      ? Omit<Views[K], "caseData"> & { readonly caseData?: ExactKeyMap<CD, CK> }
      : Views[K]
    : never;
};

export type ExactStepExpect<
  C extends StrRec,
  S extends StrRec,
  E extends StepExpect<C, S, M>,
  M extends StrRec = EmptyBindings,
> = E & {
  readonly [K in keyof E]: K extends "states" | "phases" | "debts"
    ? ExactKeyMap<E[K], keyof C & string>
    : K extends "data"
      ? ExactKeyMap<CheckEmbeddedAlias<E[K], AllAliases<C, S, M>>, keyof C & string>
      : K extends "seatDebts"
        ? ExactKeyMap<E[K], keyof S & string>
        : K extends "views"
          ? ExactViews<E[K], keyof C & string, keyof S & string>
          : K extends "trail" | "world"
            ? CheckEmbeddedAlias<E[K], AllAliases<C, S, M>>
            : K extends keyof StepExpect<C, S, M>
              ? E[K]
              : never;
};

export interface OpenInput<C extends StrRec = StrRec, P extends string = string> {
  readonly protocol: ProtocolInput<P>;
  readonly data?: Rec | undefined;
  readonly parent?: (keyof C & string) | undefined;
  readonly forRole?: RoleInput | undefined;
  readonly scope?: string | undefined;
}

type SeatLabelsOpt = { readonly labels?: Readonly<Record<string, string>> | undefined };

export type BindSeatInput<C extends StrRec = StrRec, R extends string = string> = SeatLabelsOpt &
  (
    | { readonly binding: "case"; readonly role: RoleInput<R>; readonly case: keyof C & string }
    | { readonly binding: "all"; readonly role: RoleInput<R> }
    | {
        readonly binding: "field";
        readonly role: RoleInput<R>;
        readonly field: string;
        readonly value: string;
      }
    | {
        readonly binding: "ancestor";
        readonly role: RoleInput<R>;
        readonly protocol: ProtocolInput;
        readonly case: keyof C & string;
      }
  );

export interface RoleAvailabilityInput {
  readonly role: RoleInput;
  readonly available: boolean;
  readonly reason?: string | undefined;
}

interface CheckEventBase {
  readonly kind: "check";
  readonly check: CheckInput;
  readonly args: Rec;
  readonly ok: boolean;
}

export type WorldEventInput<Src extends string = string> =
  | (CheckEventBase & { readonly hint?: string | undefined; readonly evidence?: undefined })
  | (CheckEventBase & { readonly evidence: Evidence; readonly hint?: undefined })
  | {
      /** Polls one `config.sources` instance at the scenario clock (ADR 0047 decision 8). */
      readonly kind: "source";
      readonly instance: Src;
    };

/** The instance names of an inline config's `sources`; any name when the config is a path or set later. */
export type SourceNames<Cfg> = Cfg extends string
  ? string
  : Cfg extends { readonly sources: infer X }
    ? keyof X & string
    : Cfg extends object
      ? never
      : string;

export interface AnswerInput<
  C extends StrRec = StrRec,
  S extends StrRec = StrRec,
  M extends StrRec = EmptyBindings,
> {
  readonly case: keyof C & string;
  readonly seat: keyof S & string;
  readonly message?: (keyof M & string) | undefined;
  readonly payload: Rec;
}

export interface RunnerReportInput<S extends StrRec = StrRec> {
  readonly seat: keyof S & string;
  readonly report: RunnerReport;
}

export interface MessageInput<C extends StrRec = StrRec, S extends StrRec = StrRec> {
  readonly case: keyof C & string;
  readonly seat: keyof S & string;
  readonly toRole: RoleInput;
  readonly messageKind: MessageKindInput;
  readonly payload: Rec;
}

export interface ReadInput<S extends StrRec = StrRec, M extends StrRec = StrRec> {
  readonly seat: keyof S & string;
  readonly message: keyof M & string;
}

export type ClockInput =
  | { readonly at: string; readonly advanceMs?: never }
  | { readonly advanceMs: number; readonly at?: never };

export interface CancelInput<C extends StrRec = StrRec> {
  readonly case: keyof C & string;
  readonly reason: string;
}

export type WaitTargetInput<C extends StrRec = StrRec> =
  | { readonly kind: "case"; readonly case: keyof C & string }
  | { readonly kind: "check"; readonly check: CheckInput; readonly args?: Rec | undefined };

export interface WaitInput<C extends StrRec = StrRec, S extends StrRec = StrRec> {
  readonly case: keyof C & string;
  readonly seat: keyof S & string;
  readonly targets: readonly WaitTargetInput<C>[];
  readonly reason?: string | undefined;
}

export interface WithdrawInput<C extends StrRec = StrRec, S extends StrRec = StrRec> {
  readonly case: keyof C & string;
  readonly seat: keyof S & string;
  readonly reason?: string | undefined;
}

export interface AdoptInput {
  readonly spec: SpecInput;
  readonly migration?: Rec | undefined;
}

export interface NamespacedInput {
  readonly kind: `${string}.${string}`;
  readonly [key: string]: unknown;
}

export interface StepOptions<
  C extends StrRec,
  S extends StrRec,
  M extends StrRec,
  E extends StepExpect<C, S, M>,
> {
  readonly id?: string | undefined;
  readonly note?: string | undefined;
  readonly bind?: never;
  readonly expect?: ExactStepExpect<C, S, E, M> | undefined;
}

export interface BindStepOptions<
  C extends StrRec,
  S extends StrRec,
  M extends StrRec,
  B extends StepBindMap<C>,
  E extends StepExpect<C & BoundCasesFrom<B>, S & BoundSeatsFrom<B>, M & BoundMessagesFrom<B>>,
> {
  readonly id?: string | undefined;
  readonly note?: string | undefined;
  readonly bind: LiteralBindMap<C, B, S, M>;
  readonly expect?:
    | ExactStepExpect<C & BoundCasesFrom<B>, S & BoundSeatsFrom<B>, E, M & BoundMessagesFrom<B>>
    | undefined;
}

export type ScopeAliasMap<
  Outer extends StrRec,
  Local extends Readonly<Record<string, keyof Outer & string>>,
> = {
  readonly [K in keyof Local & string]: Local[K] extends keyof Outer & string
    ? Outer[Local[K]]
    : never;
};

export interface ScenarioStepV1 {
  readonly note?: string;
  readonly input: Rec;
  readonly bind?: Rec<Rec>;
  readonly expect?: Rec;
}

export interface TelarScenarioV1 {
  readonly format: "telar.scenario/1";
  readonly id: string;
  readonly title: string;
  readonly stories?: readonly string[];
  readonly spec: string | TelarSpecV1;
  readonly config?: ConfigInput;
  readonly world?: WorldConfig;
  readonly steps: readonly ScenarioStepV1[];
}

export interface ScenarioInit {
  readonly id: string;
  readonly title: string;
  readonly spec: SpecInput;
  readonly stories?: NonEmpty<string> | undefined;
  readonly config?: ConfigInput | undefined;
  readonly world?: WorldConfig | undefined;
}

type AC<C extends StrRec, A extends string, P extends string> = C & Record<A, P>;
type AS<S extends StrRec, A extends string, R extends string> = S & Record<A, R>;
type BC<C extends StrRec, B extends StepBindMap<C>> = C & BoundCasesFrom<B>;
type BS<S extends StrRec, B extends Rec<{ readonly kind: string }>> = S & BoundSeatsFrom<B>;
type BM<M extends StrRec, B extends Rec<{ readonly kind: string }>> = M & BoundMessagesFrom<B>;

export interface ScenarioBuilder<
  C extends StrRec = EmptyBindings,
  S extends StrRec = EmptyBindings,
  M extends StrRec = EmptyBindings,
  Src extends string = string,
> {
  world(world: WorldConfig): ScenarioBuilder<C, S, M, Src>;
  config<const Cfg extends ConfigInput>(config: Cfg): ScenarioBuilder<C, S, M, SourceNames<Cfg>>;

  open<
    const A extends string,
    const P extends string,
    const E extends StepExpect<AC<C, A, P>, S, M> = StepExpect<AC<C, A, P>, S, M>,
  >(
    alias: LiteralAlias<A, AllAliases<C, S, M>>,
    input: OpenInput<C, P>,
    options?: StepOptions<AC<C, A, P>, S, M, E>,
  ): ScenarioBuilder<AC<C, A, P>, S, M, Src>;
  open<
    const A extends string,
    const P extends string,
    const B extends StepBindMap<AC<C, A, P>>,
    const E extends StepExpect<BC<AC<C, A, P>, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<AC<C, A, P>, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    alias: LiteralAlias<A, AllAliases<C, S, M>>,
    input: OpenInput<C, P>,
    options: BindStepOptions<AC<C, A, P>, S, M, B, E>,
  ): ScenarioBuilder<BC<AC<C, A, P>, B>, BS<S, B>, BM<M, B>, Src>;

  openUnbound<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: OpenInput<C>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  bindSeat<
    const A extends string,
    const R extends string,
    const E extends StepExpect<C, AS<S, A, R>, M> = StepExpect<C, AS<S, A, R>, M>,
  >(
    alias: LiteralAlias<A, AllAliases<C, S, M>>,
    input: BindSeatInput<C, R>,
    options?: StepOptions<C, AS<S, A, R>, M, E>,
  ): ScenarioBuilder<C, AS<S, A, R>, M, Src>;

  closeSeat<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    seat: keyof S & string,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  runnerReport<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: RunnerReportInput<S>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  roleAvailability<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: RoleAvailabilityInput,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  answer<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: AnswerInput<C, S, M>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  answer<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    input: AnswerInput<C, S, M>,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  message<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: MessageInput<C, S>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  message<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    input: MessageInput<C, S>,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  read<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: ReadInput<S, M>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  read<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    input: ReadInput<S, M>,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  worldEvent<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    event: WorldEventInput<Src>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  worldEvent<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    event: WorldEventInput<Src>,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  clock<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: ClockInput,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  clock<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    input: ClockInput,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  cancel<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: CancelInput<C>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  wait<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: WaitInput<C, S>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  withdraw<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: WithdrawInput<C, S>,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  withdraw<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    input: WithdrawInput<C, S>,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  adopt<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: AdoptInput,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;

  extension<const E extends StepExpect<C, S, M> = StepExpect<C, S, M>>(
    input: NamespacedInput,
    options?: StepOptions<C, S, M, E>,
  ): ScenarioBuilder<C, S, M, Src>;
  extension<
    const B extends StepBindMap<C>,
    const E extends StepExpect<BC<C, B>, BS<S, B>, BM<M, B>> = StepExpect<
      BC<C, B>,
      BS<S, B>,
      BM<M, B>
    >,
  >(
    input: NamespacedInput,
    options: BindStepOptions<C, S, M, B, E>,
  ): ScenarioBuilder<BC<C, B>, BS<S, B>, BM<M, B>, Src>;

  withScope<
    const CM extends Readonly<Record<string, keyof C & string>>,
    const SM extends Readonly<Record<string, keyof S & string>>,
    const MM extends Readonly<Record<string, keyof M & string>> = EmptyBindings,
    NC extends StrRec = StrRec,
    NS extends StrRec = StrRec,
    NM extends StrRec = EmptyBindings,
  >(
    prefix: string,
    map: { readonly cases: CM; readonly seats: SM; readonly messages?: MM },
    fn: (
      sub: ScenarioBuilder<ScopeAliasMap<C, CM>, ScopeAliasMap<S, SM>, ScopeAliasMap<M, MM>, Src>,
    ) => ScenarioBuilder<NC, NS, NM, Src>,
  ): ScenarioBuilder<C, S, M, Src>;

  build(): TelarScenarioV1;
}
