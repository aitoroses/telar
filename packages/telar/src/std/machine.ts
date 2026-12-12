import type { Source, SourcesConfig, DefinedInstallation } from "../spec.js";
import {
  answer,
  bound,
  contract,
  decodeSendHookArgs,
  defineInstallation,
  defineView,
  defineSource,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
  type StandardSchema,
  type WorldPowers,
  type GranteeGrantsDecl,
  type RosterInput,
} from "../spec.js";
import { parseIsoUtc } from "../iso.js";

interface WindowReading {
  readonly id: string;
  readonly usedFraction: number;
  readonly resetsAt?: number;
}

export type QuotaReading =
  | {
      readonly kind: "observed";
      readonly observedAt: number;
      readonly windows: readonly WindowReading[];
    }
  | { readonly kind: "unavailable" };

export type QuotaReader = (account: string, nowMs: number, powers: WorldPowers) => QuotaReading;

export interface MachineConfig {
  readonly name: string;
  readonly delegate?: readonly Decision[];
  readonly capacity: { readonly turns: number };
  readonly accounts: Readonly<
    Record<
      string,
      {
        readonly provider: string;
        readonly cap: number;
        readonly perTurn?: number;
        readonly reserve?: number;
        readonly enabled?: boolean;
      }
    >
  >;
  readonly installations: Readonly<Record<string, { readonly accounts: readonly string[] }>>;
  readonly policy: {
    readonly spend: readonly (readonly string[])[];
    readonly quota: { readonly refreshMs: number; readonly staleAfterMs: number };
    readonly leases: { readonly heartbeatMs: number; readonly expiresAfterMs: number };
  };
  readonly grants?: Readonly<Record<string, GranteeGrantsDecl>>;
}

interface PollOptions {
  readonly account: string;
  readonly provider: string;
  readonly refreshMs: number;
}
const unavailable = { kind: "unavailable" } as const;
const positive = (n: unknown): n is number =>
  typeof n === "number" && Number.isSafeInteger(n) && n > 0;
const fraction = (n: number) => Number.isFinite(n) && n >= 0 && n <= 1;
const identifier = (s: string) => typeof s === "string" && /^[a-z][a-z0-9-]*$/.test(s);
const valid = (value: QuotaReading, now: number) =>
  value.kind === "observed" &&
  Number.isSafeInteger(value.observedAt) &&
  value.observedAt >= 0 &&
  value.observedAt <= now &&
  value.windows.length > 0 &&
  new Set(value.windows.map((w) => w.id)).size === value.windows.length &&
  value.windows.every(
    (w) =>
      w.id.trim().length > 0 &&
      fraction(w.usedFraction) &&
      (w.resetsAt === undefined || positive(w.resetsAt)),
  );

function normalize(value: QuotaReading, now: number): QuotaReading {
  if (value.kind === "unavailable" || !valid(value, now)) return unavailable;
  return {
    kind: "observed",
    observedAt: value.observedAt,
    windows: value.windows.map(({ id, usedFraction, resetsAt }) => ({
      id,
      usedFraction,
      ...(resetsAt === undefined ? {} : { resetsAt }),
    })),
  };
}

function validate(cfg: MachineConfig) {
  const problems: { path: string; message: string; fix: string }[] = [];
  const issue = (path: string, fix: string) =>
    problems.push({ path, message: "Invalid capacity configuration", fix });
  const accounts = cfg.accounts ?? {};
  if (!Object.keys(accounts).length) issue("accounts", "Declare at least one account");
  if (!positive(cfg.capacity?.turns)) issue("capacity.turns", "Choose a positive integer");
  for (const [id, account] of Object.entries(accounts)) {
    if (!identifier(id) || !identifier(account.provider))
      issue("accounts." + id, "Use a valid account and provider id");
    if (
      !fraction(account.cap) ||
      account.cap === 0 ||
      !fraction(account.reserve ?? 0) ||
      !fraction(account.perTurn ?? 0.05) ||
      (account.perTurn ?? 0.05) <= 0 ||
      (account.perTurn ?? 0.05) > account.cap
    )
      issue(
        "accounts." + id,
        "Use positive perTurn up to the cap and a reserve between zero and one",
      );
  }
  const check = (path: string, ids: readonly string[]) => {
    if (
      ids.length === 0 ||
      ids.some((id) => !Object.hasOwn(accounts, id)) ||
      new Set(ids).size !== ids.length
    )
      issue(path, "List distinct declared accounts");
  };
  for (const [id, entry] of Object.entries(cfg.installations ?? {})) {
    if (!Array.isArray(entry.accounts))
      issue("installations." + id + ".accounts", "Supply an array of account ids");
    else check("installations." + id + ".accounts", entry.accounts);
  }
  if (
    cfg.delegate &&
    (new Set(cfg.delegate).size !== cfg.delegate.length ||
      cfg.delegate.some((d) => !decisions.includes(d)))
  )
    issue("delegate", "Choose distinct capacity decisions");
  if (!cfg.policy?.quota || !cfg.policy.leases || !Array.isArray(cfg.policy.spend)) {
    issue("policy", "Provide spending tiers, quota freshness and lease timing");
    return problems;
  }
  const { spend, quota, leases } = cfg.policy;
  if (!spend.every(Array.isArray)) {
    issue("policy.spend", "Supply an array of account tiers");
    return problems;
  }
  if (spend.length > 0) check("policy.spend", spend.flat());
  if (spend.some((tier) => tier.length === 0)) issue("policy.spend", "Remove empty tiers");
  if (
    !positive(quota.refreshMs) ||
    !positive(quota.staleAfterMs) ||
    quota.refreshMs > quota.staleAfterMs
  )
    issue("policy.quota", "Refresh within the freshness interval");
  if (
    !positive(leases.heartbeatMs) ||
    !positive(leases.expiresAfterMs) ||
    leases.expiresAfterMs <= leases.heartbeatMs
  )
    issue("policy.leases", "Allow at least one heartbeat before expiry");
  return problems;
}

function schema<T>(decode: (raw: unknown) => T | undefined): StandardSchema<T> {
  return {
    "~standard": {
      version: 1,
      vendor: "telar.std",
      validate: (raw) => {
        const value = decode(raw);
        return value === undefined
          ? { issues: [{ message: "Invalid quota source value" }] }
          : { value };
      },
    },
  };
}

const options = schema<PollOptions>((raw) => {
  if (typeof raw !== "object" || raw === null) return undefined;
  const account: unknown = Reflect.get(raw, "account"),
    provider: unknown = Reflect.get(raw, "provider"),
    refreshMs: unknown = Reflect.get(raw, "refreshMs");
  return typeof account === "string" &&
    identifier(account) &&
    typeof provider === "string" &&
    identifier(provider) &&
    positive(refreshMs)
    ? { account, provider, refreshMs }
    : undefined;
});

const sourceId = "machine/source/quota/1";
type QuotaSource = Source<
  typeof sourceId,
  PollOptions,
  { readonly reading: StandardSchema<string> }
>;
type Configured = MachineConfig & { readonly sources: SourcesConfig<readonly [QuotaSource]> };
type ResourceInstallation = DefinedInstallation<
  "machine",
  MachineConfig,
  Configured,
  readonly [],
  readonly [QuotaSource]
>;
function quotaSource(readers: Readonly<Record<string, QuotaReader>>): QuotaSource {
  return defineSource({
    id: sourceId,
    options,
    event: { reading: schema<string>((v) => (typeof v === "string" ? v : undefined)) },
    poll: ({ now, last, options: input }, powers) => {
      const at = parseIsoUtc(now);
      const previous = last === undefined ? undefined : parseIsoUtc(last.at);
      const deadline = Number(last?.key.split("/")[1]);
      if (
        at === undefined ||
        (previous !== undefined &&
          at - previous < input.refreshMs &&
          !(deadline > previous && deadline <= at))
      )
        return [];
      let snapshot: QuotaReading = unavailable;
      const read = Object.hasOwn(readers, input.provider) ? readers[input.provider] : undefined;
      if (read !== undefined) {
        try {
          snapshot = normalize(read(input.account, at, powers), at);
        } catch {
          snapshot = unavailable;
        }
      }
      const resets =
        snapshot.kind === "observed"
          ? snapshot.windows.flatMap((w) =>
              w.resetsAt !== undefined && w.resetsAt > at ? [w.resetsAt] : [],
            )
          : [];
      const key = resets.length ? now + "/" + Math.min(...resets) : now;
      return [{ key, at: now, data: { reading: JSON.stringify(snapshot) } }];
    },
  });
}

const accountsView = defineView({
  name: "accounts",
  summary: "Latest quota observation per account visible to this principal",
  sql: `WITH observations AS (
 SELECT json_extract(payload,'$.data.account') AS account, at_ms AS recorded,
 json_extract(payload,'$.data.reading') AS reading,
 row_number() OVER (PARTITION BY json_extract(payload,'$.data.account') ORDER BY seq DESC) AS position
 FROM facts WHERE kind='case-opened' AND json_extract(payload,'$.protocol')='observation'
 ) SELECT account,recorded,reading FROM observations WHERE position=1 ORDER BY account`,
  row: schema<{ account: string; recorded: number; reading: string }>((raw) => {
    if (typeof raw !== "object" || raw === null) return undefined;
    const account: unknown = Reflect.get(raw, "account"),
      recorded: unknown = Reflect.get(raw, "recorded"),
      reading: unknown = Reflect.get(raw, "reading");
    return typeof account === "string" &&
      typeof recorded === "number" &&
      typeof reading === "string"
      ? { account, recorded, reading }
      : undefined;
  }),
  columns: { account: "id", recorded: "time", reading: "text" },
  show: ["account", "recorded", "reading"],
});

const allocator = role("allocator", { view: "lineage" });
const leaseAction = contract(
  "lease-action",
  t.union(
    {
      renew: { expiresAt: t.int({ min: 1 }) },
      return: { limitedUntil: t.optional(t.int({ min: 1 })) },
    },
    { tag: "kind" },
  ),
);
const reference = t.string({ nonEmpty: true });
const lease = protocol("lease", {
  states: ["granted", "returned"],
  start: "granted",
  final: ["returned"],
  data: fields({
    installation: reference,
    seat: reference,
    turn: reference,
    explanation: t.optional(t.string()),
    account: reference,
    expiresAt: t.int({ min: 1 }),
  }),
  steps: [
    step("renew", {
      bound: bound({ max: 1000000, onLimit: allocator }),
      from: "granted",
      to: "granted",
      needs: [answer(allocator, leaseAction, ["renew"])],
    }),
    step("return", {
      from: "granted",
      to: "returned",
      needs: [answer(allocator, leaseAction, ["return"])],
    }),
  ],
});

interface Allocation extends Pick<CapacityRequest, "installation" | "groups" | "nowMs"> {
  readonly config: MachineConfig;
  readonly active: readonly { account: string; expiresAt: number }[];
  readonly overrides?: readonly Override[];
  readonly returned: readonly { account: string; at: number; limitedUntil?: number }[];
  readonly observations: readonly { account: string; reading: string; at: number }[];
}

function record(raw: unknown): raw is Record<string, unknown> {
  return typeof raw === "object" && raw !== null && !Array.isArray(raw);
}
function decodeReading(json: string, now: number): QuotaReading {
  const raw: unknown = JSON.parse(json);
  if (
    !record(raw) ||
    raw["kind"] !== "observed" ||
    typeof raw["observedAt"] !== "number" ||
    !Array.isArray(raw["windows"])
  )
    return unavailable;
  const windows: WindowReading[] = [];
  for (const value of raw["windows"]) {
    if (
      !record(value) ||
      typeof value["id"] !== "string" ||
      typeof value["usedFraction"] !== "number" ||
      (value["resetsAt"] !== undefined && typeof value["resetsAt"] !== "number")
    )
      return unavailable;
    windows.push({
      id: value["id"],
      usedFraction: value["usedFraction"],
      ...(value["resetsAt"] === undefined ? {} : { resetsAt: value["resetsAt"] }),
    });
  }
  return normalize({ kind: "observed", observedAt: raw["observedAt"], windows }, now);
}
function allocationInput(raw: unknown): raw is Allocation {
  if (
    !record(raw) ||
    !record(raw["config"]) ||
    !record(raw["config"]["capacity"]) ||
    !positive(raw["config"]["capacity"]["turns"]) ||
    !record(raw["config"]["accounts"]) ||
    !record(raw["config"]["installations"]) ||
    !record(raw["config"]["policy"])
  )
    return false;
  return (
    (raw["overrides"] === undefined ||
      (Array.isArray(raw["overrides"]) &&
        raw["overrides"].every(
          (v: unknown) =>
            record(v) &&
            typeof v["kind"] === "string" &&
            Number.isSafeInteger(v["at"]) &&
            record(v["data"]),
        ))) &&
    typeof raw["installation"] === "string" &&
    Number.isSafeInteger(raw["nowMs"]) &&
    Array.isArray(raw["groups"]) &&
    raw["groups"].every(
      (group: unknown) =>
        Array.isArray(group) && group.every((id: unknown) => typeof id === "string"),
    ) &&
    Array.isArray(raw["active"]) &&
    raw["active"].every(
      (v: unknown) => record(v) && typeof v["account"] === "string" && positive(v["expiresAt"]),
    ) &&
    Array.isArray(raw["returned"]) &&
    raw["returned"].every(
      (v: unknown) =>
        record(v) &&
        typeof v["account"] === "string" &&
        Number.isSafeInteger(v["at"]) &&
        (v["limitedUntil"] == null || positive(v["limitedUntil"])),
    ) &&
    Array.isArray(raw["observations"]) &&
    raw["observations"].every(
      (v: unknown) =>
        record(v) &&
        typeof v["account"] === "string" &&
        typeof v["reading"] === "string" &&
        Number.isSafeInteger(v["at"]),
    )
  );
}
interface Override {
  readonly observation?: { readonly account: string; readonly reading: string };
  readonly kind: string;
  readonly at: number;
  readonly data: Readonly<Record<string, unknown>>;
}
function effectivePolicy(input: Allocation) {
  const cfg = input.config;
  const accounts = { ...cfg.accounts };
  const paused = new Map<string, number>();
  let turns = cfg.capacity.turns;
  let spend = cfg.policy.spend;
  for (const { at, kind, data, observation } of input.overrides ?? []) {
    const end = data["expires"];
    if (!record(end)) continue;
    let expiry = end["kind"] === "duration" && positive(end["ms"]) ? at + end["ms"] : end["at"];
    if (end["kind"] === "reset") {
      if (!observation || observation.account !== end["account"]) continue;
      const reading = decodeReading(observation.reading, at);
      if (reading.kind !== "observed" || at - reading.observedAt >= cfg.policy.quota.staleAfterMs)
        continue;
      expiry = reading.windows.find((w) => w.id === end["window"])?.resetsAt;
    }
    if (!positive(expiry) || expiry <= input.nowMs || at > input.nowMs) continue;
    const id = data["account"];
    if (kind === "limit" && positive(data["turns"]))
      turns = Math.min(cfg.capacity.turns, data["turns"]);
    if (kind === "setSpendingOrder" && Array.isArray(data["order"])) {
      const order: unknown[] = data["order"];
      if (
        order.length &&
        order.every((key): key is string => typeof key === "string" && Object.hasOwn(accounts, key))
      )
        spend = [...new Set(order)].map((key) => [key]);
    }
    if (typeof id !== "string" || !Object.hasOwn(accounts, id)) continue;
    const base = cfg.accounts[id];
    if (!base) continue;
    if (kind === "pause") paused.set(id, expiry);
    if (kind === "reserve" && typeof data["fraction"] === "number" && fraction(data["fraction"]))
      accounts[id] = { ...base, reserve: Math.max(base.reserve ?? 0, data["fraction"]) };
  }
  return {
    cfg: { ...cfg, capacity: { turns }, accounts, policy: { ...cfg.policy, spend } },
    paused,
  };
}
const owner = role("owner", { view: "all" });
const delegate = role("delegate", { view: "lineage" });
const deadline = t.int({ min: 1 });
const decisions = ["pause", "reserve", "limit", "setSpendingOrder"] as const;
type Decision = (typeof decisions)[number];
function control(cfg: MachineConfig) {
  const [first, ...rest] = Object.keys(cfg.accounts);
  const account = first === undefined ? reference : t.enum([first, ...rest]);
  const expiry = {
    reason: reference,
    expires: t.union(
      {
        duration: { ms: deadline },
        deadline: { at: deadline },
        reset: { account, window: reference },
      },
      { tag: "kind" },
    ),
  };
  const decision = contract(
    "capacity-change",
    t.union(
      {
        pause: { ...expiry, account },
        reserve: { ...expiry, account, fraction: t.number({ min: 0, max: 1 }) },
        limit: { ...expiry, turns: t.int({ min: 1 }) },
        setSpendingOrder: { ...expiry, order: t.array(account, { nonEmpty: true }) },
        close: { reason: reference },
      },
      { tag: "kind" },
    ),
  );

  const changes = bound("changes", { max: 1000000, onLimit: owner });
  return protocol("capacity", {
    data: fields({}),
    states: ["open", "closed"],
    start: "open",
    final: ["closed"],
    standing: ["open"],
    steps: [
      step("close", {
        from: "open",
        to: "closed",
        optional: true,
        needs: [answer(owner, decision, ["close"])],
      }),
      ...decisions.map((kind) =>
        step(kind === "setSpendingOrder" ? "spend" : kind, {
          from: "open",
          to: "open",
          optional: true,
          bound: changes,
          needs: [
            answer(cfg.delegate?.includes(kind) ? [owner, delegate] : [owner], decision, [kind]),
          ],
        }),
      ),
    ],
  });
}
function allocate(input: unknown) {
  if (!allocationInput(input)) throw new Error("Invalid allocation request");
  const { cfg, paused } = effectivePolicy(input);
  const timing = cfg.policy.leases;
  if (input.active.length >= cfg.capacity.turns)
    return {
      ...timing,
      reason: input.active.some((item) => item.expiresAt <= input.nowMs)
        ? "quarantined"
        : "capacity",
    };
  const state: Record<string, AccountState> = {};
  for (const id of Object.keys(cfg.accounts)) {
    const observation = input.observations
      .filter((item) => item.account === id)
      .toSorted((a, b) => b.at - a.at)[0];
    let reading: QuotaReading = unavailable;
    if (observation) {
      try {
        reading = decodeReading(observation.reading, input.nowMs);
      } catch {
        reading = unavailable;
      }
    }
    const returned = input.returned.filter((item) => item.account === id);
    const limitedUntil = returned.reduce(
      (at, item) => Math.max(at, item.limitedUntil ?? 0),
      paused.get(id) ?? 0,
    );
    const observed = reading.kind === "observed" ? reading.observedAt : 0;
    const outstanding =
      input.active.filter((item) => item.account === id).length +
      returned.filter((item) => item.at >= observed).length;
    state[id] = {
      reading,
      limitedUntil,
      committedFraction: outstanding * (cfg.accounts[id]?.perTurn ?? 0.05),
    };
  }
  const result = explain(cfg, { ...input, state });
  return { ...timing, ...result, reason: result.preferred ? "granted" : "unavailable" };
}

const historyRow = schema<{ caseId: string; at: number; details: string }>((raw) => {
  if (!record(raw)) return undefined;
  const { caseId, at, details } = raw;
  return typeof caseId === "string" && typeof at === "number" && typeof details === "string"
    ? { caseId, at, details }
    : undefined;
});
const historyColumns = { caseId: "id", at: "time", details: "text" } as const;
const historyShow = ["caseId", "at", "details"] as const;
const leasesView = defineView({
  name: "leases",
  summary: "Granted turns with their latest renewal or confirmed return",
  sql: `SELECT o.case_id AS caseId,o.at_ms AS at,
 json_object('grant',json_extract(o.payload,'$.data'),'latest',
  (SELECT json_extract(a.payload,'$.payload') FROM facts a
   WHERE a.kind='answer-recorded' AND a.case_id=o.case_id ORDER BY a.seq DESC LIMIT 1)) AS details
 FROM facts o WHERE o.kind='case-opened' AND json_extract(o.payload,'$.protocol')='lease' ORDER BY o.seq DESC`,
  row: historyRow,
  columns: historyColumns,
  show: historyShow,
});
const overridesView = defineView({
  name: "overrides",
  summary: "Capacity decisions with the expiry supplied by the answering seat",
  sql: `SELECT a.case_id AS caseId,a.at_ms AS at,json_extract(a.payload,'$.payload') AS details
 FROM facts a JOIN facts o ON o.case_id=a.case_id AND o.kind='case-opened'
 WHERE a.kind='answer-recorded' AND json_extract(o.payload,'$.protocol')='capacity' ORDER BY a.seq DESC`,
  row: historyRow,
  columns: historyColumns,
  show: historyShow,
});
function create(
  readers: Readonly<Record<string, QuotaReader>>,
  capabilities: readonly ("network" | "process" | "files")[] = [],
): ResourceInstallation {
  const source = quotaSource(readers);
  const observation = protocol("observation", {
    states: ["received", "recorded"],
    start: "received",
    final: ["recorded"],
    data: fields({ account: t.string({ nonEmpty: true }), reading: t.string({ nonEmpty: true }) }),
    steps: [step("record", { from: "received", to: "recorded" })],
  });

  const configure = (cfg: MachineConfig) => ({
    name: cfg.name,
    ...(cfg.delegate ? { delegate: cfg.delegate } : {}),
    initialCases: [{ kind: "open", protocol: "capacity", data: {} }],
    seating: {
      roles: { allocator: { manual: true }, owner: { manual: true }, delegate: { manual: true } },
    },
    capacity: { turns: cfg.capacity?.turns ?? 0 },
    accounts: Object.fromEntries(
      Object.entries(cfg.accounts ?? {}).map(
        ([id, { provider, cap, reserve, enabled, perTurn }]) => [
          id,
          {
            provider,
            cap,
            ...(perTurn === undefined ? {} : { perTurn }),
            ...(reserve === undefined ? {} : { reserve }),
            ...(enabled === undefined ? {} : { enabled }),
          },
        ],
      ),
    ),
    installations: Object.fromEntries(
      Object.entries(cfg.installations ?? {}).map(([id, { accounts }]) => [id, { accounts }]),
    ),
    policy: {
      spend: cfg.policy?.spend ?? [],
      quota: {
        refreshMs: cfg.policy?.quota?.refreshMs ?? 0,
        staleAfterMs: cfg.policy?.quota?.staleAfterMs ?? 0,
      },
      leases: {
        heartbeatMs: cfg.policy?.leases?.heartbeatMs ?? 0,
        expiresAfterMs: cfg.policy?.leases?.expiresAfterMs ?? 0,
      },
    },
    ...(cfg.grants ? { grants: cfg.grants } : {}),
    sources: Object.fromEntries(
      Object.entries(cfg.accounts ?? {})
        .filter(([, v]) => v.enabled !== false)
        .map(([account, v]) => [
          account,
          {
            source: sourceId,
            options: {
              account,
              provider: v.provider,
              refreshMs: cfg.policy?.quota?.refreshMs ?? 0,
            },
            opens: { protocol: "observation", data: { account } },
          } as const,
        ]),
    ),
  });
  return defineInstallation<
    "machine",
    MachineConfig,
    ReturnType<typeof configure>,
    readonly [],
    readonly [typeof source]
  >({
    name: "machine",
    config: configure,
    capabilities,
    sources: [source],
    views: [accountsView, leasesView, overridesView],
    fills: {
      "hook:machine.allocate": (args) => allocate(args),
      "hook:machine.send": (args) =>
        decodeSendHookArgs(args).case.protocol === "lease"
          ? { allow: false, reason: "Only the runtime host can settle a lease" }
          : { allow: true },
    },
    admit: validate,
    spec: (cfg) => {
      const capacity = control(cfg);
      const roster: RosterInput = {
        seating: {},
        bindings: { allocator: { by: "case" }, owner: { by: "all" }, delegate: { by: "case" } },
        caps: Object.fromEntries(Object.entries(cfg.accounts).map(([key, v]) => [key, v.cap])),
        grants: cfg.grants ?? {},
      };
      return installation({
        name: "machine",
        roles: [owner, allocator, delegate],
        hooks: { send: "machine.send" },
        classes: [],
        root: capacity,
        protocols: [observation, lease, capacity],
        roster,
        rules: {
          capacity: cfg.capacity,
          accounts: cfg.accounts,
          installations: cfg.installations,
          policy: cfg.policy,
        },
      });
    },
  });
}

interface AccountState {
  readonly reading?: QuotaReading;
  readonly limitedUntil?: number;
  readonly committedFraction?: number;
}

interface CapacityRequest {
  readonly installation: string;
  readonly groups: readonly (readonly string[])[];
  readonly nowMs: number;
  readonly state: Readonly<Record<string, AccountState>>;
}

type Reason = "disabled" | "limited" | "missing" | "stale" | "refresh" | "exhausted" | "eligible";
interface AccountDecision {
  readonly account: string;
  readonly reason: Reason;
  readonly nextAt?: number;
}

function status(cfg: MachineConfig, id: string, state: AccountState, now: number): AccountDecision {
  const account = cfg.accounts[id];
  if (!account || account.enabled === false) return { account: id, reason: "disabled" };
  if (state.limitedUntil !== undefined && state.limitedUntil > now)
    return { account: id, reason: "limited", nextAt: state.limitedUntil };
  if (!fraction(state.committedFraction ?? 0)) return { account: id, reason: "exhausted" };
  const reading = state.reading;
  if (!reading || reading.kind === "unavailable" || !valid(reading, now))
    return { account: id, reason: "missing" };
  if (now - reading.observedAt >= cfg.policy.quota.staleAfterMs)
    return { account: id, reason: "stale" };
  const cap = Math.min(account.cap, 1 - (account.reserve ?? 0));
  const blocked = reading.windows.filter(
    (w) => w.usedFraction + (state.committedFraction ?? 0) + (account.perTurn ?? 0.05) > cap,
  );
  const resets = reading.windows.flatMap((w) => (w.resetsAt === undefined ? [] : [w.resetsAt]));
  if (resets.some((at) => at <= now)) return { account: id, reason: "refresh" };
  if (blocked.length > 0) {
    const deadlines = blocked.flatMap((w) => (w.resetsAt === undefined ? [] : [w.resetsAt]));
    return {
      account: id,
      reason: "exhausted",
      ...(deadlines.length === blocked.length ? { nextAt: Math.max(...deadlines) } : {}),
    };
  }
  return {
    account: id,
    reason: "eligible",
    ...(resets.length > 0 ? { nextAt: Math.min(...resets) } : {}),
  };
}

function explain(
  cfg: MachineConfig,
  request: CapacityRequest,
): {
  readonly accounts: readonly AccountDecision[];
  readonly preferred?: string;
  readonly retryAt?: number;
} {
  if (!Number.isSafeInteger(request.nowMs) || request.nowMs < 0)
    throw new RangeError("Expected UTC milliseconds");
  const allowed = new Set(
    Object.hasOwn(cfg.installations, request.installation)
      ? cfg.installations[request.installation]?.accounts
      : [],
  );
  const tier = (id: string) => {
    const index = cfg.policy.spend.findIndex((items) => items.includes(id));
    return index < 0 ? cfg.policy.spend.length : index;
  };
  const accounts: AccountDecision[] = [];
  let preferred: string | undefined;
  for (const group of request.groups) {
    const results = group
      .filter((id) => allowed.has(id) && Object.hasOwn(cfg.accounts, id))
      .map((id) => status(cfg, id, request.state[id] ?? {}, request.nowMs));
    accounts.push(...results);
    preferred ??= results
      .filter((item) => item.reason === "eligible")
      .toSorted(
        (a, b) =>
          tier(a.account) - tier(b.account) || (a.nextAt ?? Infinity) - (b.nextAt ?? Infinity),
      )[0]?.account;
  }
  if (preferred !== undefined) return { accounts, preferred };
  const retry = accounts.flatMap((item) => (item.nextAt === undefined ? [] : [item.nextAt]));
  return { accounts, ...(retry.length > 0 ? { retryAt: Math.min(...retry) } : {}) };
}

export const machine: ResourceInstallation & {
  readonly explain: typeof explain;
  readonly withReaders: typeof create;
} = Object.freeze({ ...create({}), explain, withReaders: create });
