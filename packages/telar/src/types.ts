export type JsonPrimitive = string | number | boolean | null;
export type JsonValue = JsonPrimitive | readonly JsonValue[] | JsonObject;
export interface JsonObject {
  readonly [key: string]: JsonValue;
}

export type NonEmpty<T> = readonly [T, ...T[]];
export type Rec<V> = Readonly<Record<string, V>>;
export type Audience = "person" | "agent";
export type ViewKind = "lineage" | "blind" | "all";
export type EffortLevel = "low" | "medium" | "high";
export type RecordMode = "set" | "append";
export type BriefPiece = "you" | "owes" | "guide" | "asked" | "parentOrder" | "file" | "summary";

export interface SchemaAnnotations {
  readonly description?: string;
  readonly examples?: readonly JsonValue[];
  readonly audience?: Audience;
  readonly guide?: string;
}

export interface StructFieldDecl {
  readonly schema: TypeSchema;
  readonly optional?: true;
}

export type TypeSchema =
  | (SchemaAnnotations & {
      readonly kind: "string";
      readonly brand?: string;
      readonly nonEmpty?: boolean;
      readonly maxLength?: number;
      readonly validator?: string;
    })
  | (SchemaAnnotations & {
      readonly kind: "number";
      readonly brand?: string;
      readonly integer?: boolean;
      readonly min?: number;
      readonly max?: number;
      readonly exclusiveMin?: number;
      readonly exclusiveMax?: number;
    })
  | (SchemaAnnotations & {
      readonly kind: "boolean";
      readonly brand?: string;
    })
  | (SchemaAnnotations & {
      readonly kind: "literal";
      readonly value: string | number | boolean;
    })
  | (SchemaAnnotations & {
      readonly kind: "enum";
      readonly values: NonEmpty<string>;
    })
  | (SchemaAnnotations & {
      readonly kind: "array";
      readonly item: TypeSchema;
      readonly nonEmpty?: boolean;
    })
  | (SchemaAnnotations & {
      readonly kind: "struct";
      readonly fields: Rec<StructFieldDecl>;
      readonly validator?: string;
    })
  | (SchemaAnnotations & {
      readonly kind: "union";
      readonly tag: string;
      readonly variants: Rec<TypeSchema>;
    })
  | (SchemaAnnotations & {
      readonly kind: "ref";
      readonly schema: string;
    });

export interface DelegationDecl {
  readonly role: string;
  readonly forRole: string;
}

export interface EvidenceDelegationDecl {
  readonly role: string;
  readonly forRole: string;
  readonly field: string;
  readonly kinds: NonEmpty<string>;
}

export interface ClassDecl {
  readonly authorizedRoles: NonEmpty<string>;
  readonly delegatedWhenAway?: readonly DelegationDecl[];
  readonly delegatedWithEvidence?: readonly EvidenceDelegationDecl[];
  readonly requires: readonly string[];
  readonly admitsImpossible: boolean;
  readonly guide?: string;
}

export interface ViewPolicyDecl {
  readonly view: ViewKind;
  readonly includePredecessor?: boolean;
}

export type SeatLabelsDecl = Rec<NonEmpty<string>>;

export type SectionArgDecl = "$case" | "$parent" | { readonly $field: string };

export interface DisplaySectionDecl {
  readonly view: string;
  readonly args?: Rec<SectionArgDecl>;
  readonly show?: readonly string[];
  readonly limit?: number;
}

export interface DisplayDecl {
  readonly title?: string;
  readonly prompt?: string;
  readonly link?: string;
  readonly fields?: readonly string[];
  readonly sections?: readonly DisplaySectionDecl[];
}

export interface RoleProtocolBriefDecl {
  /** One closed child can return a field to the seat that requested it. */
  readonly childReply?: {
    readonly protocol: string;
    readonly state: string;
    readonly parentField: string;
    readonly childField: string;
    readonly recipientField: string;
    readonly field: string;
  };
  readonly fields?: readonly string[];
  readonly sections?: readonly DisplaySectionDecl[];
}

export type RoleBriefMapDecl = Rec<RoleProtocolBriefDecl>;

export interface RoleDecl extends ViewPolicyDecl {
  readonly seatLabels?: SeatLabelsDecl;
  readonly guide?: string;
  readonly brief?: readonly BriefPiece[] | RoleBriefMapDecl;
}

export interface CheckObserveDecl {
  readonly observer: string;
  readonly params: JsonObject;
}

export interface CheckDecl {
  readonly input: string;
  readonly evaluator?: string;
  readonly observe?: CheckObserveDecl;
  readonly advisory?: boolean;
  readonly guide?: string;
}

export interface ActionDecl {
  readonly input: string;
  readonly output: string;
  readonly class?: string;
  readonly revert?: string;
  readonly release?: string;
  readonly reversible?: boolean;
  readonly guide?: string;
}

export type MessageFieldName = "id" | "kind" | "toRole" | "case";

export type MissArgDecl =
  | { readonly $message: MessageFieldName }
  | { readonly $literal: JsonValue };

export type MissActionDecl =
  | { readonly kind: "redeliver" }
  | {
      readonly kind: "open";
      readonly protocol: string;
      readonly forRole: string;
      readonly dataMap: Rec<MissArgDecl>;
    };

export type SpecAckDecl =
  | { readonly kind: "none" }
  | {
      readonly kind: "read";
      readonly within: number;
      readonly onMiss: NonEmpty<MissActionDecl>;
    }
  | {
      readonly kind: "answer";
      readonly shape: string;
      readonly within: number;
      readonly onMiss: NonEmpty<MissActionDecl>;
    };

export interface MessageDecl {
  readonly payload: string;
  readonly template: string;
  readonly ack: SpecAckDecl;
}

export type ArgValue =
  | { readonly $field: string }
  | { readonly $answer: string }
  | { readonly $seat: "id" | "role" }
  | { readonly $cause: "fact" }
  | { readonly $case: "id" }
  | { readonly $literal: JsonValue };

export interface ChildFilterDecl {
  readonly childField: string;
  readonly parentField: string;
}

export interface SeatLabelNeedDecl {
  readonly key: string;
  readonly values: NonEmpty<string>;
}

export type NeedDecl =
  | {
      readonly kind: "check";
      readonly check: string;
      readonly args: Rec<ArgValue>;
      readonly expect?: boolean;
      readonly guide?: string;
    }
  | {
      readonly kind: "any";
      readonly of: readonly [NeedDecl, NeedDecl, ...NeedDecl[]];
      readonly guide?: string;
    }
  | {
      readonly kind: "answer";
      readonly roles: NonEmpty<string>;
      readonly shape: string;
      readonly variants?: NonEmpty<string>;
      readonly seatLabel?: SeatLabelNeedDecl;
      readonly guide?: string;
    }
  | { readonly kind: "authorization"; readonly class: string; readonly guide?: string }
  | {
      readonly kind: "authorization";
      readonly classFromCaseField: string;
      readonly allowedClasses: NonEmpty<string>;
      readonly guide?: string;
    }
  | {
      readonly kind: "children";
      readonly protocol?: string;
      readonly condition: "ended";
      readonly where?: ChildFilterDecl;
      readonly allowEmpty: boolean;
      readonly guide?: string;
    }
  | {
      readonly kind: "children";
      readonly protocol?: string;
      readonly condition: "state";
      readonly state: string;
      readonly where?: ChildFilterDecl;
      readonly allowEmpty: boolean;
      readonly guide?: string;
    }
  | {
      readonly kind: "children";
      readonly protocol?: string;
      readonly condition: "ended-in";
      readonly state: string;
      readonly where?: ChildFilterDecl;
      readonly allowEmpty: boolean;
      readonly replacements?: string;
      readonly guide?: string;
    }
  | {
      readonly kind: "children";
      readonly protocol?: string;
      readonly condition: "ended-in";
      readonly states: NonEmpty<string>;
      readonly where?: ChildFilterDecl;
      readonly allowEmpty: boolean;
      readonly replacements?: string;
      readonly guide?: string;
    }
  | {
      readonly kind: "children";
      readonly protocol?: string;
      readonly condition: "any-ended-in";
      readonly state: string;
      readonly where?: ChildFilterDecl;
      readonly allowEmpty: false;
      readonly guide?: string;
    }
  | {
      readonly kind: "children";
      readonly protocol?: string;
      readonly condition: "any-ended-in";
      readonly states: NonEmpty<string>;
      readonly where?: ChildFilterDecl;
      readonly allowEmpty: false;
      readonly guide?: string;
    }
  | {
      readonly kind: "message";
      readonly messageKind: string;
      readonly fromRoles: NonEmpty<string>;
      readonly guide?: string;
    }
  | { readonly kind: "bound-reached"; readonly step: string; readonly guide?: string }
  | { readonly kind: "cases-ended"; readonly field: string; readonly guide?: string }
  | {
      readonly kind: "parent";
      readonly parentField: string;
      readonly op: "eq" | "ne";
      readonly childField: string;
      readonly guide?: string;
    }
  | { readonly kind: "slot"; readonly slot: string; readonly guide?: string };

export type EffectDecl =
  | {
      readonly kind: "record-data";
      readonly mode: RecordMode;
      readonly targetField: string;
      readonly fromAnswerField: string;
    }
  | {
      readonly kind: "record-data";
      readonly mode: RecordMode;
      readonly targetField: string;
      readonly value: ArgValue;
    }
  | {
      readonly kind: "record-data";
      readonly mode: RecordMode;
      readonly targetField: string;
      readonly valueMap: Rec<ArgValue>;
    }
  | {
      readonly kind: "open-child";
      readonly protocol: string;
      readonly under?: string;
      readonly forRole: string;
      readonly seatScopeFromField?: string;
      readonly dataMap: Rec<ArgValue>;
    }
  | {
      readonly kind: "emit-message";
      readonly messageKind: string;
      readonly toRole: string;
      readonly payloadMap?: Rec<ArgValue>;
    }
  | { readonly kind: "call-action"; readonly action: string; readonly args: Rec<ArgValue> }
  | { readonly kind: "cancel-children"; readonly reason: ArgValue };

export interface BoundByFieldDecl {
  readonly field: string;
  readonly values: Rec<number>;
}

export interface BoundDecl {
  readonly max: number;
  readonly byField?: BoundByFieldDecl;
  readonly onLimit: string;
  readonly guide?: string;
}

export interface BoundRefDecl {
  readonly ref: string;
}

export type StepBoundDecl = BoundDecl | BoundRefDecl;

export interface StepDecl {
  readonly order?: string;
  readonly name: string;
  readonly from: string;
  readonly to: string;
  readonly needs: readonly NeedDecl[];
  readonly then: readonly EffectDecl[];
  readonly bound?: StepBoundDecl;
  readonly optional?: boolean;
  readonly guide?: string;
}

export interface FieldByFieldDecl {
  readonly field: string;
  readonly values: Rec<JsonValue>;
}

export type EngineManagedFieldPolicy =
  | { readonly default?: JsonValue; readonly allowFromParentEffect?: boolean }
  | {
      readonly byField: FieldByFieldDecl;
      readonly default: JsonValue;
      readonly allowFromParentEffect?: false;
    }
  | { readonly digestOf: string; readonly allowFromParentEffect?: boolean }
  | { readonly fromPredecessor: string; readonly allowFromParentEffect?: false };

export interface WithdrawDecl {
  readonly roles: NonEmpty<string>;
  readonly states?: NonEmpty<string>;
  readonly then: readonly EffectDecl[];
  readonly guide?: string;
}

export interface ProtocolDecl {
  readonly states: readonly [string, string, ...string[]];
  readonly start: string;
  readonly final: NonEmpty<string>;
  readonly standing?: readonly string[];
  readonly orderBy?: string;
  readonly slots?: Rec<NonEmpty<string>>;
  readonly data: string;
  readonly openData?: string;
  readonly engineManagedFields?: Rec<EngineManagedFieldPolicy>;
  readonly predecessorField?: string;
  readonly predecessorProtocol?: string;
  readonly roleViews?: Rec<ViewPolicyDecl>;
  readonly brief?: readonly BriefPiece[];
  readonly roleBriefs?: Rec<readonly BriefPiece[]>;
  readonly display?: DisplayDecl;
  readonly guide?: string;
  readonly children: readonly string[];
  readonly bounds?: Rec<BoundDecl>;
  readonly acks?: Rec<SpecAckDecl>;
  readonly upcaster?: string;
  readonly steps: NonEmpty<StepDecl>;
  readonly withdraw?: WithdrawDecl;
}

export interface FallbackSeatBindingDecl {
  readonly provider: string;
  readonly model: string;
  readonly effort: EffortLevel;
}

export interface SeatBindingDecl extends FallbackSeatBindingDecl {
  readonly fallback?: FallbackSeatBindingDecl;
}

export type NetworkScheme = "http" | "https";
export type HttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD";

export interface ProcessGrantDecl {
  readonly executable: string;
  readonly args?: readonly string[] | undefined;
  readonly argsPrefix?: readonly string[] | undefined;
}

export interface RootGrantDecl {
  readonly root: string;
}

export type FilesGrantMode = "read" | "read-write";

export interface FilesGrantDecl {
  readonly root: string;
  readonly mode?: FilesGrantMode | undefined;
}

export interface NetworkGrantDecl {
  readonly scheme?: NetworkScheme | undefined;
  readonly authority: string;
  readonly methods?: NonEmpty<HttpMethod> | undefined;
  readonly pathPrefixes?: NonEmpty<string> | undefined;
  readonly secrets?: readonly string[] | undefined;
}

export interface GitGrantDecl {
  readonly repos?: readonly string[] | undefined;
  readonly pushBranches?: readonly string[] | undefined;
}

export interface GranteeGrantsDecl {
  readonly process?: readonly ProcessGrantDecl[] | undefined;
  readonly roots?: readonly RootGrantDecl[] | undefined;
  readonly files?: readonly FilesGrantDecl[] | undefined;
  readonly network?: readonly NetworkGrantDecl[] | undefined;
  readonly clock?: boolean | undefined;
  readonly read?: boolean | undefined;
  readonly instances?: readonly string[] | undefined;
  readonly git?: GitGrantDecl | undefined;
}

export type RoleBindingDecl<Field extends string = string, Protocol extends string = string> =
  | { readonly by: "case" }
  | { readonly by: "all" }
  | { readonly by: "field"; readonly field: Field }
  | { readonly by: "ancestor"; readonly protocol: Protocol };

export interface RosterDecl {
  readonly seating: Rec<SeatBindingDecl>;
  readonly bindings?: Rec<RoleBindingDecl>;
  readonly caps: Rec<number>;
  readonly spendCapUsd?: number;
  readonly grants: Rec<GranteeGrantsDecl>;
  readonly slots?: Rec<number | { readonly limit: number; readonly reserved: number }>;
}

export interface HooksDecl {
  readonly send?: string;
}

export interface TelarSpecV1 {
  readonly format: "telar.spec/1";
  readonly profile?: "m1";
  readonly name: string;
  readonly schemas: Rec<TypeSchema>;
  readonly classes: Rec<ClassDecl>;
  readonly roles: Rec<RoleDecl>;
  readonly checks: Rec<CheckDecl>;
  readonly actions: Rec<ActionDecl>;
  readonly messages: Rec<MessageDecl>;
  readonly root: string;
  readonly protocols: Rec<ProtocolDecl>;
  readonly roster: RosterDecl;
  readonly hooks?: HooksDecl;
  readonly rules?: JsonObject;
}
