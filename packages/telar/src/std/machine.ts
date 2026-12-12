import type { Source, SourcesConfig, DefinedInstallation } from "../spec.js";
import {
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
  readonly capacity: { readonly turns: number };
  readonly accounts: Readonly<
    Record<
      string,
      {
        readonly provider: string;
        readonly cap: number;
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
  const accounts = cfg.accounts;
  if (!positive(cfg.capacity.turns)) issue("capacity.turns", "Choose a positive integer");
  for (const [id, account] of Object.entries(accounts)) {
    if (!identifier(id) || !identifier(account.provider))
      issue("accounts." + id, "Use a valid account and provider id");
    if (!fraction(account.cap) || account.cap === 0 || !fraction(account.reserve ?? 0))
      issue("accounts." + id, "Choose a positive cap and a reserve between zero and one");
  }
  const check = (path: string, ids: readonly string[]) => {
    if (
      ids.length === 0 ||
      ids.some((id) => !Object.hasOwn(accounts, id)) ||
      new Set(ids).size !== ids.length
    )
      issue(path, "List distinct declared accounts");
  };
  for (const [id, entry] of Object.entries(cfg.installations)) {
    check("installations." + id + ".accounts", entry.accounts);
  }
  const { spend, quota, leases } = cfg.policy;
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
 SELECT json_extract(payload,'$.data.account') AS account, at_ms AS observed,
 json_extract(payload,'$.data.reading') AS reading,
 row_number() OVER (PARTITION BY json_extract(payload,'$.data.account') ORDER BY seq DESC) AS position
 FROM facts WHERE kind='case-opened' AND json_extract(payload,'$.protocol')='observation'
 ) SELECT account,observed,reading FROM observations WHERE position=1 ORDER BY account`,
  row: schema<{ account: string; observed: number; reading: string }>((raw) => {
    if (typeof raw !== "object" || raw === null) return undefined;
    const account: unknown = Reflect.get(raw, "account"),
      observed: unknown = Reflect.get(raw, "observed"),
      reading: unknown = Reflect.get(raw, "reading");
    return typeof account === "string" &&
      typeof observed === "number" &&
      typeof reading === "string"
      ? { account, observed, reading }
      : undefined;
  }),
  columns: { account: "id", observed: "time", reading: "text" },
  show: ["account", "observed", "reading"],
});

function create(readers: Readonly<Record<string, QuotaReader>>): ResourceInstallation {
  const source = quotaSource(readers);
  const observation = protocol("observation", {
    states: ["received", "recorded"],
    start: "received",
    final: ["recorded"],
    data: fields({ account: t.string({ nonEmpty: true }), reading: t.string({ nonEmpty: true }) }),
    steps: [step("record", { from: "received", to: "recorded" })],
  });
  const owner = role("owner", { view: "all" });
  const configure = (cfg: MachineConfig) => ({
    name: cfg.name,
    capacity: { turns: cfg.capacity?.turns },
    accounts: Object.fromEntries(
      Object.entries(cfg.accounts ?? {}).map(([id, { provider, cap, reserve, enabled }]) => [
        id,
        {
          provider,
          cap,
          ...(reserve === undefined ? {} : { reserve }),
          ...(enabled === undefined ? {} : { enabled }),
        },
      ]),
    ),
    installations: Object.fromEntries(
      Object.entries(cfg.installations ?? {}).map(([id, { accounts }]) => [id, { accounts }]),
    ),
    policy: cfg.policy,
    ...(cfg.grants ? { grants: cfg.grants } : {}),
    sources: Object.fromEntries(
      Object.entries(cfg.accounts ?? {})
        .filter(([, v]) => v.enabled !== false)
        .map(([account, v]) => [
          account,
          {
            source: sourceId,
            options: { account, provider: v.provider, refreshMs: cfg.policy.quota.refreshMs },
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
    sources: [source],
    views: [accountsView],
    admit: validate,
    spec: (cfg) => {
      const roster: RosterInput = {
        seating: {},
        caps: Object.fromEntries(Object.entries(cfg.accounts).map(([key, v]) => [key, v.cap])),
        grants: cfg.grants ?? {},
      };
      return installation({
        name: "machine",
        roles: [owner],
        classes: [],
        root: observation,
        protocols: [observation],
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
    (w) => w.usedFraction + (state.committedFraction ?? 0) >= cap,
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
