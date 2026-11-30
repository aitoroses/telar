import { describe, expect, it } from "vitest";
import {
  ack,
  answer,
  append,
  authorize,
  bound,
  cause,
  childrenEnded,
  childrenEndedIn,
  compile,
  contract,
  defineClass,
  emit,
  engine,
  fields,
  fromAnswer,
  guide,
  installation,
  message,
  msg,
  openChild,
  openOnMiss,
  protocol,
  protocolRef,
  redeliver,
  role,
  roleView,
  set,
  step,
  t,
  type ProtocolDecl,
} from "../src/spec.js";
import { admitWithTelar } from "./telar-bin.js";

const HOUR_MS = 3_600_000;
const ENGINEERING_TEXT_MAX = 2000;
const nonEmpty = t.string({ nonEmpty: true });

const agentText = (description: string, examples?: readonly string[]) =>
  t.string({
    nonEmpty: true,
    audience: "agent",
    description,
    ...(examples !== undefined ? { examples } : {}),
  });

const engineeringText = (maxLength: number, description: string) =>
  t.string({ nonEmpty: true, maxLength, audience: "agent", description });

const briefText = (maxLength: number, description: string) =>
  t.string({ nonEmpty: true, maxLength, audience: "person", description });

const user = role("user", { view: "all" });
const chiefOfStaff = role("chief-of-staff", { view: "all" });
const lead = role("lead", { view: "lineage" });
const reviewer = role("reviewer", { view: "blind", seatLabels: { rung: ["cheap", "strong"] } });
const architect = role("architect", { view: "all", seatLabels: { rung: ["strong"] } });

const decideAsUser = defineClass("decide-as-user", {
  authorized: [user],
  delegatedWhenAway: [{ role: chiefOfStaff, for: user }],
});
const money = defineClass("money", { authorized: [user] });
const credentials = defineClass("credentials", { authorized: [user] });
const people = defineClass("people", { authorized: [user] });
const irreversible = defineClass("irreversible", { authorized: [user] });
const work = defineClass("work", { authorized: [user, chiefOfStaff, lead] });

const decisionClasses = [decideAsUser, money, credentials, people, irreversible] as const;

const optionId = t.string({
  nonEmpty: true,
  brand: "OptionId",
  audience: "agent",
  description: "Stable identifier for this option",
});

const typedRef = contract("typed-ref", {
  kind: agentText("Kind of referenced resource (for example, case, pr, project, repo)"),
  id: agentText("Identifier of the referenced resource within its kind"),
  title: t.string({
    nonEmpty: true,
    audience: "person",
    description: "One-line human-readable title shown as the link label",
  }),
});

const briefOption = contract("brief-option", {
  id: optionId,
  label: briefText(40, "The option, in a few words"),
  consequence: briefText(200, "What happens if this option is chosen"),
});

const briefRecommendation = contract(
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

const stdBrief = contract(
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
    urgency: t.enum(["low", "normal", "blocking"], {
      description: "How urgently the reader must respond",
      audience: "person",
      examples: ["normal", "blocking"],
    }),
  },
  {
    validator: "telar.std/brief/2",
    description: "Structured Brief for a person",
  },
);

const decisionClass = contract(
  "decision-class",
  t.enum(["decide-as-user", "money", "credentials", "people", "irreversible"], {
    description: "Authorization class governing this decision",
    audience: "agent",
  }),
);

const nonReservedOp = contract(
  "non-reserved-op",
  t.union(
    {
      SetPriority: {
        project: agentText("Target project id", ["beta"]),
        level: t.enum(["low", "normal", "high"], {
          description: "New priority level",
          audience: "agent",
        }),
      },
      ScheduleWindow: {
        project: agentText("Target project id", ["beta"]),
        window: t.enum(["now", "next", "later"], {
          description: "Scheduling window",
          audience: "agent",
        }),
      },
      AcceptScope: {
        project: agentText("Target project id", ["beta"]),
        scopeId: agentText("Scope identifier to accept", ["v2"]),
      },
    },
    {
      description: "Non-reserved operation delegable when the User is away",
      audience: "agent",
    },
  ),
);

const approveSpendOp = contract(
  "approve-spend-op",
  t.tagged(
    "ApproveSpend",
    {
      budgetRef: agentText("Budget reference to charge", ["infra-q4"]),
      maxUsd: t.number({
        exclusiveMin: 0,
        description: "Maximum spend authorized in USD",
        audience: "agent",
        examples: [500],
      }),
    },
    { description: "Reserved money spend authorization", audience: "agent" },
  ),
);

const grantCredentialOp = contract(
  "grant-credential-op",
  t.tagged(
    "GrantCredential",
    {
      secretRef: agentText("Secret reference to grant", ["env:PROD_KEY"]),
      target: agentText("Target system receiving the credential", ["ci"]),
    },
    { description: "Reserved credential grant", audience: "agent" },
  ),
);

const sendExternalMessageOp = contract(
  "send-external-message-op",
  t.tagged(
    "SendExternalMessage",
    {
      recipientRef: agentText("External recipient reference", ["ext:partner"]),
      channel: agentText("Delivery channel for the external message", ["email"]),
    },
    { description: "Reserved external message to people", audience: "agent" },
  ),
);

const removeContractOp = contract(
  "remove-contract-op",
  t.tagged(
    "RemoveContract",
    {
      contractRef: agentText("Irreversible contract or resource reference", ["ctr-9"]),
    },
    { description: "Reserved irreversible removal", audience: "agent" },
  ),
);

const pendingOp = contract(
  "pending-op",
  t.unionOf([
    nonReservedOp,
    approveSpendOp,
    grantCredentialOp,
    sendExternalMessageOp,
    removeContractOp,
  ]),
);

const decisionOutcome = t.enum(["approve", "reject"], {
  description: "Whether the pending operation is approved or rejected",
  audience: "agent",
});

const recordedDecision = contract(
  "recorded-decision",
  {
    operation: pendingOp,
    outcome: decisionOutcome,
    rationale: agentText("Why this decision was taken"),
    class: decisionClass,
  },
  { description: "Recorded authorization decision", audience: "agent" },
);

const talkingAnswer = contract(
  "talking-answer",
  t.union({
    Note: {
      understood: agentText("What the chief of staff understood from the conversation"),
      openQuestions: t.optional(
        t.array(agentText("An open question still unresolved"), {
          description: "Remaining open questions",
          audience: "agent",
        }),
      ),
    },
    Reply: {
      summary: agentText("Concise summary of the reply"),
      understood: agentText("What the chief of staff understood and records"),
    },
    Order: {
      project: agentText("Project id that owns this outcome", ["demo-app"]),
      title: agentText("Short outcome title"),
      doneWhen: agentText("Observable condition that closes the outcome"),
      subtraction: engineeringText(ENGINEERING_TEXT_MAX, "What this outcome removes or simplifies"),
    },
    AskNonReserved: { brief: stdBrief, operation: nonReservedOp },
    AskSpend: { brief: stdBrief, operation: approveSpendOp },
    AskCredential: { brief: stdBrief, operation: grantCredentialOp },
    AskExternalMessage: { brief: stdBrief, operation: sendExternalMessageOp },
    AskIrreversible: { brief: stdBrief, operation: removeContractOp },
    DecideNonReserved: {
      operation: nonReservedOp,
      outcome: decisionOutcome,
      rationale: agentText("Why this non-reserved operation is approved or rejected"),
    },
    DecideSpend: {
      operation: approveSpendOp,
      outcome: decisionOutcome,
      rationale: agentText("Why this spend is approved or rejected"),
    },
    DecideCredential: {
      operation: grantCredentialOp,
      outcome: decisionOutcome,
      rationale: agentText("Why this credential grant is approved or rejected"),
    },
    DecideExternalMessage: {
      operation: sendExternalMessageOp,
      outcome: decisionOutcome,
      rationale: agentText("Why this external message is approved or rejected"),
    },
    DecideIrreversible: {
      operation: removeContractOp,
      outcome: decisionOutcome,
      rationale: agentText("Why this irreversible action is approved or rejected"),
    },
    CloseRequest: { reason: agentText("Why the conversation is ready to close") },
  }),
);

const waitingAnswer = contract(
  "waiting-on-you-answer",
  t.union({
    UserReply: { reply: agentText("The User's reply to the pending question") },
    ResolveDecision: {
      outcome: decisionOutcome,
      rationale: agentText("Reason for approving or rejecting the pending operation"),
    },
  }),
);

const reopenRequest = contract(
  "reopen-request",
  t.tagged("Reopen", {
    reason: agentText("Why the closing conversation is reopened"),
  }),
);

const askBriefPayload = contract("ask-brief-payload", { brief: stdBrief });
const briefReturnedPayload = contract("brief-returned-payload", {
  missing: engineeringText(
    ENGINEERING_TEXT_MAX,
    "What is missing from the Brief before it can reach the User",
  ),
});
const missedAckAnswer = contract(
  "missed-ack-answer",
  t.tagged("Handled", {
    note: engineeringText(ENGINEERING_TEXT_MAX, "How the missed acknowledgement was handled"),
  }),
);

const missedAckRef = protocolRef("missed-ack");
const outcomeRef = protocolRef("outcome");
const clarityRef = protocolRef("clarity", {
  states: ["asking", "settled-yes", "settled-missing"],
  final: ["settled-yes", "settled-missing"],
});

const defaultMiss = [
  redeliver(),
  openOnMiss(missedAckRef, {
    for: chiefOfStaff,
    data: { message: msg.id, messageKind: msg.kind, toRole: msg.toRole },
  }),
] as const;

const askBrief = message("ask-brief", {
  payload: askBriefPayload,
  template: (p) => guide`${p.brief}`,
  ack: ack.read({ within: 4 * HOUR_MS, onMiss: defaultMiss }),
});

const briefReturned = message("brief-returned", {
  payload: briefReturnedPayload,
  template: (p) => guide`${p.missing}`,
  ack: ack.answer({ shape: "ack", within: HOUR_MS, onMiss: defaultMiss }),
});

const convFields = fields({
  kind: t.enum(["subject", "person", "ritual"]),
  title: nonEmpty,
  doneWhen: nonEmpty,
  area: nonEmpty,
  escalationQuestion: engine(t.optional(nonEmpty), { allowFromParentEffect: true }),
  notes: t.array(nonEmpty),
  decisions: engine(t.array(recordedDecision), { default: [] }),
  pendingOperation: engine(t.optional(pendingOp)),
  pendingDecisionClass: engine(t.optional(decisionClass)),
  pendingBrief: engine(t.optional(stdBrief)),
  pendingAsk: engine(t.optional(nonEmpty)),
  previousCase: t.optional(nonEmpty),
});

const decisionRoutes = [
  { decide: "DecideNonReserved", ask: "AskNonReserved", suffix: "non-reserved", cls: decideAsUser },
  { decide: "DecideSpend", ask: "AskSpend", suffix: "money", cls: money },
  { decide: "DecideCredential", ask: "AskCredential", suffix: "credentials", cls: credentials },
  { decide: "DecideExternalMessage", ask: "AskExternalMessage", suffix: "people", cls: people },
  {
    decide: "DecideIrreversible",
    ask: "AskIrreversible",
    suffix: "irreversible",
    cls: irreversible,
  },
] as const;

function buildConversationInstallation(opts: {
  readonly defaultMaxExchanges: number;
  readonly areaMaxExchanges: Readonly<Record<string, number>>;
}) {
  const exchanges = bound("exchanges", {
    max: opts.defaultMaxExchanges,
    byField: { field: convFields.area, values: opts.areaMaxExchanges },
    onLimit: chiefOfStaff,
  });

  const conversation = protocol("conversation", {
    states: ["open", "talking", "checking-brief", "waiting-on-you", "closing", "closed"],
    start: "open",
    final: ["closed"],
    data: convFields,
    predecessor: { field: convFields.previousCase },
    roleViews: [roleView(chiefOfStaff, "lineage", { includePredecessor: true })],
    children: [outcomeRef, clarityRef],
    steps: [
      step("start", { from: "open", to: "talking" }),
      step("exchange", {
        from: "talking",
        to: "talking",
        needs: [answer(chiefOfStaff, talkingAnswer, ["Note", "Reply"])],
        then: [append(convFields.notes, fromAnswer("understood"))],
        bound: exchanges,
      }),
      ...decisionRoutes.map(({ decide, suffix, cls }) =>
        step(`decide-${suffix}`, {
          from: "talking",
          to: "talking",
          needs: [answer([user, chiefOfStaff], talkingAnswer, [decide]), authorize(cls)],
          then: [
            append(convFields.decisions, {
              operation: fromAnswer("operation"),
              outcome: fromAnswer("outcome"),
              rationale: fromAnswer("rationale"),
              class: cls.name,
            }),
          ],
          bound: exchanges,
        }),
      ),
      step("order-outcome", {
        from: "talking",
        to: "talking",
        needs: [answer(chiefOfStaff, talkingAnswer, ["Order"])],
        then: [
          openChild(outcomeRef, {
            for: lead,
            seatScopeFrom: "project",
            data: {
              project: fromAnswer("project"),
              title: fromAnswer("title"),
              doneWhen: fromAnswer("doneWhen"),
              subtraction: fromAnswer("subtraction"),
              governingDecisions: convFields.decisions,
            },
          }),
        ],
        bound: exchanges,
      }),
      ...decisionRoutes.map(({ ask, suffix, cls }) =>
        step(`ask-${suffix}`, {
          from: "talking",
          to: "checking-brief",
          needs: [answer(chiefOfStaff, talkingAnswer, [ask])],
          then: [
            set(convFields.pendingOperation, fromAnswer("operation")),
            set(convFields.pendingDecisionClass, cls.name),
            set(convFields.pendingBrief, fromAnswer("brief")),
            set(convFields.pendingAsk, cause.fact),
            openChild(clarityRef, {
              for: reviewer,
              data: {
                question: "clarity",
                questionVersion: "1",
                outcomes: ["yes", "missing"],
                input: fromAnswer("brief"),
                subject: cause.fact,
              },
            }),
          ],
          bound: exchanges,
        }),
      ),
      step("brief-clear", {
        from: "checking-brief",
        to: "waiting-on-you",
        needs: [
          childrenEndedIn(clarityRef, "settled-yes", {
            where: { childField: "subject", parentField: convFields.pendingAsk },
            allowEmpty: false,
          }),
        ],
        then: [emit(askBrief, { to: user, payload: { brief: convFields.pendingBrief } })],
      }),
      step("brief-unclear", {
        from: "checking-brief",
        to: "talking",
        needs: [
          childrenEndedIn(clarityRef, "settled-missing", {
            where: { childField: "subject", parentField: convFields.pendingAsk },
            allowEmpty: false,
          }),
        ],
      }),
      step("user-answers", {
        from: "waiting-on-you",
        to: "talking",
        needs: [answer(user, waitingAnswer, ["UserReply"])],
        then: [append(convFields.notes, fromAnswer("reply"))],
      }),
      step("resolve-pending-decision", {
        from: "waiting-on-you",
        to: "talking",
        needs: [
          answer([user, chiefOfStaff], waitingAnswer, ["ResolveDecision"]),
          authorize.fromField(convFields.pendingDecisionClass, decisionClasses),
        ],
        then: [
          append(convFields.decisions, {
            operation: convFields.pendingOperation,
            outcome: fromAnswer("outcome"),
            rationale: fromAnswer("rationale"),
            class: convFields.pendingDecisionClass,
          }),
        ],
      }),
      step("begin-close", {
        from: "talking",
        to: "closing",
        needs: [answer([user, chiefOfStaff], talkingAnswer, ["CloseRequest"])],
      }),
      step("reopen-close", {
        from: "closing",
        to: "talking",
        needs: [answer([user, chiefOfStaff], reopenRequest)],
        bound: exchanges,
      }),
      step("finish", {
        from: "closing",
        to: "closed",
        needs: [childrenEnded({ allowEmpty: true })],
      }),
    ],
  });

  // Companion protocols so the full installation admits cleanly in telar-core
  const outcomeData = fields({
    project: nonEmpty,
    title: nonEmpty,
    doneWhen: nonEmpty,
    subtraction: nonEmpty,
    governingDecisions: engine(t.array(recordedDecision), {
      default: [],
      allowFromParentEffect: true,
    }),
  });
  const outcomeStub = protocol("outcome", {
    states: ["open", "closed"],
    start: "open",
    final: ["closed"],
    data: outcomeData,
    steps: [step("done", { from: "open", to: "closed" })],
  });

  const clarityData = fields({
    question: nonEmpty,
    questionVersion: nonEmpty,
    outcomes: t.array(nonEmpty),
    input: stdBrief,
    subject: nonEmpty,
    lastRationale: engine(t.optional(nonEmpty)),
  });
  const clarityAnswer = contract(
    "clarity-answer",
    t.union({
      Yes: { rationale: nonEmpty },
      Missing: { rationale: nonEmpty },
    }),
  );
  const clarityStub = protocol("clarity", {
    states: ["asking", "settled-yes", "settled-missing"],
    start: "asking",
    final: ["settled-yes", "settled-missing"],
    data: clarityData,
    steps: [
      step("settle-yes", {
        from: "asking",
        to: "settled-yes",
        needs: [answer(reviewer, clarityAnswer, ["Yes"])],
      }),
      step("settle-missing", {
        from: "asking",
        to: "settled-missing",
        needs: [answer(reviewer, clarityAnswer, ["Missing"])],
        then: [
          set(clarityData.lastRationale, fromAnswer("rationale")),
          emit(briefReturned, { to: chiefOfStaff, payload: { missing: fromAnswer("rationale") } }),
        ],
      }),
    ],
  });

  const missedAckData = fields({
    message: nonEmpty,
    messageKind: nonEmpty,
    toRole: nonEmpty,
    note: engine(t.optional(nonEmpty)),
  });
  const missedAckStub = protocol("missed-ack", {
    states: ["open", "handled"],
    start: "open",
    final: ["handled"],
    data: missedAckData,
    steps: [
      step("handle", {
        from: "open",
        to: "handled",
        needs: [answer(chiefOfStaff, missedAckAnswer)],
        then: [set(missedAckData.note, fromAnswer("note"))],
      }),
    ],
  });

  return compile(
    installation({
      name: "guild-conversation-fixture",
      governedBy: irreversible,
      roles: [user, chiefOfStaff, lead, reviewer, architect],
      classes: [...decisionClasses, work],
      root: conversation,
      protocols: [conversation, outcomeStub, clarityStub, missedAckStub],
      messages: [askBrief, briefReturned],
      roster: {
        seating: {
          "chief-of-staff": { provider: "anthropic", model: "claude-sonnet", effort: "medium" },
        },
        caps: { anthropic: 0.9 },
        grants: {},
      },
    }),
  );
}

/**
 * Expected telar.spec/1 ProtocolDecl matching guild's current conversation.ts
 * (with T1 normalization: `fromAnswerField: f` -> `value: { $answer: f }` on exchange and user-answers).
 */
const EXPECTED_GUILD_CONVERSATION: ProtocolDecl = {
  states: ["open", "talking", "checking-brief", "waiting-on-you", "closing", "closed"],
  start: "open",
  final: ["closed"],
  data: "conversation-data",
  openData: "conversation-open-data",
  engineManagedFields: {
    escalationQuestion: { allowFromParentEffect: true },
    decisions: { default: [], allowFromParentEffect: false },
    pendingOperation: { allowFromParentEffect: false },
    pendingDecisionClass: { allowFromParentEffect: false },
    pendingBrief: { allowFromParentEffect: false },
    pendingAsk: { allowFromParentEffect: false },
  },
  predecessorField: "previousCase",
  roleViews: { "chief-of-staff": { view: "lineage", includePredecessor: true } },
  children: ["outcome", "clarity"],
  bounds: {
    exchanges: {
      max: 50,
      byField: { field: "area", values: { alpha: 2, beta: 50 } },
      onLimit: "chief-of-staff",
    },
  },
  steps: [
    { name: "start", from: "open", to: "talking", needs: [], then: [] },
    {
      name: "exchange",
      from: "talking",
      to: "talking",
      needs: [
        {
          kind: "answer",
          roles: ["chief-of-staff"],
          shape: "talking-answer",
          variants: ["Note", "Reply"],
        },
      ],
      then: [
        {
          kind: "record-data",
          mode: "append",
          targetField: "notes",
          value: { $answer: "understood" },
        },
      ],
      bound: { ref: "exchanges" },
    },
    ...(
      [
        ["DecideNonReserved", "decide-non-reserved", "decide-as-user"],
        ["DecideSpend", "decide-money", "money"],
        ["DecideCredential", "decide-credentials", "credentials"],
        ["DecideExternalMessage", "decide-people", "people"],
        ["DecideIrreversible", "decide-irreversible", "irreversible"],
      ] as const
    ).map(([variant, stepName, cls]) => ({
      name: stepName,
      from: "talking",
      to: "talking",
      needs: [
        {
          kind: "answer" as const,
          roles: ["user", "chief-of-staff"] as const,
          shape: "talking-answer",
          variants: [variant] as const,
        },
        { kind: "authorization" as const, class: cls },
      ],
      then: [
        {
          kind: "record-data" as const,
          mode: "append" as const,
          targetField: "decisions",
          valueMap: {
            operation: { $answer: "operation" },
            outcome: { $answer: "outcome" },
            rationale: { $answer: "rationale" },
            class: { $literal: cls },
          },
        },
      ],
      bound: { ref: "exchanges" },
    })),
    {
      name: "order-outcome",
      from: "talking",
      to: "talking",
      needs: [
        {
          kind: "answer",
          roles: ["chief-of-staff"],
          shape: "talking-answer",
          variants: ["Order"],
        },
      ],
      then: [
        {
          kind: "open-child",
          protocol: "outcome",
          forRole: "lead",
          seatScopeFromField: "project",
          dataMap: {
            project: { $answer: "project" },
            title: { $answer: "title" },
            doneWhen: { $answer: "doneWhen" },
            subtraction: { $answer: "subtraction" },
            governingDecisions: { $field: "decisions" },
          },
        },
      ],
      bound: { ref: "exchanges" },
    },
    ...(
      [
        ["AskNonReserved", "ask-non-reserved", "decide-as-user"],
        ["AskSpend", "ask-money", "money"],
        ["AskCredential", "ask-credentials", "credentials"],
        ["AskExternalMessage", "ask-people", "people"],
        ["AskIrreversible", "ask-irreversible", "irreversible"],
      ] as const
    ).map(([variant, stepName, cls]) => ({
      name: stepName,
      from: "talking",
      to: "checking-brief",
      needs: [
        {
          kind: "answer" as const,
          roles: ["chief-of-staff"] as const,
          shape: "talking-answer",
          variants: [variant] as const,
        },
      ],
      then: [
        {
          kind: "record-data" as const,
          mode: "set" as const,
          targetField: "pendingOperation",
          value: { $answer: "operation" },
        },
        {
          kind: "record-data" as const,
          mode: "set" as const,
          targetField: "pendingDecisionClass",
          value: { $literal: cls },
        },
        {
          kind: "record-data" as const,
          mode: "set" as const,
          targetField: "pendingBrief",
          value: { $answer: "brief" },
        },
        {
          kind: "record-data" as const,
          mode: "set" as const,
          targetField: "pendingAsk",
          value: { $cause: "fact" as const },
        },
        {
          kind: "open-child" as const,
          protocol: "clarity",
          forRole: "reviewer",
          dataMap: {
            question: { $literal: "clarity" },
            questionVersion: { $literal: "1" },
            outcomes: { $literal: ["yes", "missing"] },
            input: { $answer: "brief" },
            subject: { $cause: "fact" as const },
          },
        },
      ],
      bound: { ref: "exchanges" },
    })),
    {
      name: "brief-clear",
      from: "checking-brief",
      to: "waiting-on-you",
      needs: [
        {
          kind: "children",
          protocol: "clarity",
          condition: "ended-in",
          state: "settled-yes",
          where: { childField: "subject", parentField: "pendingAsk" },
          allowEmpty: false,
        },
      ],
      then: [
        {
          kind: "emit-message",
          messageKind: "ask-brief",
          toRole: "user",
          payloadMap: { brief: { $field: "pendingBrief" } },
        },
      ],
    },
    {
      name: "brief-unclear",
      from: "checking-brief",
      to: "talking",
      needs: [
        {
          kind: "children",
          protocol: "clarity",
          condition: "ended-in",
          state: "settled-missing",
          where: { childField: "subject", parentField: "pendingAsk" },
          allowEmpty: false,
        },
      ],
      then: [],
    },
    {
      name: "user-answers",
      from: "waiting-on-you",
      to: "talking",
      needs: [
        {
          kind: "answer",
          roles: ["user"],
          shape: "waiting-on-you-answer",
          variants: ["UserReply"],
        },
      ],
      then: [
        {
          kind: "record-data",
          mode: "append",
          targetField: "notes",
          value: { $answer: "reply" },
        },
      ],
    },
    {
      name: "resolve-pending-decision",
      from: "waiting-on-you",
      to: "talking",
      needs: [
        {
          kind: "answer",
          roles: ["user", "chief-of-staff"],
          shape: "waiting-on-you-answer",
          variants: ["ResolveDecision"],
        },
        {
          kind: "authorization",
          classFromCaseField: "pendingDecisionClass",
          allowedClasses: ["decide-as-user", "money", "credentials", "people", "irreversible"],
        },
      ],
      then: [
        {
          kind: "record-data",
          mode: "append",
          targetField: "decisions",
          valueMap: {
            operation: { $field: "pendingOperation" },
            outcome: { $answer: "outcome" },
            rationale: { $answer: "rationale" },
            class: { $field: "pendingDecisionClass" },
          },
        },
      ],
    },
    {
      name: "begin-close",
      from: "talking",
      to: "closing",
      needs: [
        {
          kind: "answer",
          roles: ["user", "chief-of-staff"],
          shape: "talking-answer",
          variants: ["CloseRequest"],
        },
      ],
      then: [],
    },
    {
      name: "reopen-close",
      from: "closing",
      to: "talking",
      needs: [{ kind: "answer", roles: ["user", "chief-of-staff"], shape: "reopen-request" }],
      then: [],
      bound: { ref: "exchanges" },
    },
    {
      name: "finish",
      from: "closing",
      to: "closed",
      needs: [{ kind: "children", condition: "ended", allowEmpty: true }],
      then: [],
    },
  ],
};

describe("guild conversation protocol parity fixture", () => {
  it("compiles to the exact telar.spec/1 ProtocolDecl, schemas, messages, classes, and roles", () => {
    const spec = buildConversationInstallation({
      defaultMaxExchanges: 50,
      areaMaxExchanges: { alpha: 2, beta: 50 },
    });

    expect(spec.protocols["conversation"]).toEqual(EXPECTED_GUILD_CONVERSATION);
    expect(spec.messages["ask-brief"]).toEqual({
      payload: "ask-brief-payload",
      template: "{{brief}}",
      ack: {
        kind: "read",
        within: 4 * HOUR_MS,
        onMiss: [
          { kind: "redeliver" },
          {
            kind: "open",
            protocol: "missed-ack",
            forRole: "chief-of-staff",
            dataMap: {
              message: { $message: "id" },
              messageKind: { $message: "kind" },
              toRole: { $message: "toRole" },
            },
          },
        ],
      },
    });
    expect(spec.messages["brief-returned"]).toEqual({
      payload: "brief-returned-payload",
      template: "{{missing}}",
      ack: {
        kind: "answer",
        shape: "ack",
        within: HOUR_MS,
        onMiss: [
          { kind: "redeliver" },
          {
            kind: "open",
            protocol: "missed-ack",
            forRole: "chief-of-staff",
            dataMap: {
              message: { $message: "id" },
              messageKind: { $message: "kind" },
              toRole: { $message: "toRole" },
            },
          },
        ],
      },
    });

    // Verify nested union flattening (pending-op) and standalone tagged struct (approve-spend-op)
    const pendingSchema = spec.schemas["pending-op"];
    expect(pendingSchema?.kind).toBe("union");
    if (pendingSchema?.kind === "union") {
      expect(Object.keys(pendingSchema.variants)).toEqual([
        "SetPriority",
        "ScheduleWindow",
        "AcceptScope",
        "ApproveSpend",
        "GrantCredential",
        "SendExternalMessage",
        "RemoveContract",
      ]);
      const approveVariant = pendingSchema.variants["ApproveSpend"];
      expect(approveVariant?.kind).toBe("struct");
      if (approveVariant?.kind === "struct") {
        expect(Object.hasOwn(approveVariant.fields, "_tag")).toBe(false);
      }
    }
    const standaloneApprove = spec.schemas["approve-spend-op"];
    expect(standaloneApprove?.kind).toBe("struct");
    if (standaloneApprove?.kind === "struct") {
      expect(standaloneApprove.fields["_tag"]).toEqual({
        schema: { kind: "literal", value: "ApproveSpend" },
      });
    }

    // Verify real telar binary admission
    const admitted = admitWithTelar(spec);
    expect(JSON.parse(admitted.showJson)).toMatchObject({ format: "telar.show/1" });
  });

  it("omits byField on exchanges bound when areaMaxExchanges is empty", () => {
    const spec = buildConversationInstallation({
      defaultMaxExchanges: 50,
      areaMaxExchanges: {},
    });
    expect(spec.protocols["conversation"]?.bounds?.["exchanges"]).toEqual({
      max: 50,
      onLimit: "chief-of-staff",
    });
  });
});
