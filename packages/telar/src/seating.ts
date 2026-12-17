import type { AnyRunner, RunnerIdOf, RunnerOptionsOf } from "./runner.js";
import { RuntimeError, type Profile, type RuntimeMode } from "./runtime.js";

/** The key a seat is bound by, as `seat-bound.binding` records it in `telar.trail/1`. */
export type SeatKey =
  | { readonly kind: "case"; readonly case_id: string }
  | { readonly kind: "all" }
  | { readonly kind: "field"; readonly field: string; readonly value: string }
  | { readonly kind: "ancestor"; readonly protocol: string; readonly case_id: string };
export type RunnerOptions = Readonly<Record<string, unknown>>;

export type InstalledRunnerChoice<Runners extends readonly AnyRunner[]> =
  Runners[number] extends infer R
    ? R extends AnyRunner
      ? { readonly runner: RunnerIdOf<R>; readonly options?: RunnerOptionsOf<R> | undefined }
      : never
    : never;

export type RunnerChoice<Runners extends readonly AnyRunner[] = readonly []> =
  | InstalledRunnerChoice<Runners>
  | {
      readonly runner?: undefined;
      readonly options?: RunnerOptionsOf<Runners[number]> | undefined;
    };

export type SeatRunner<Runners extends readonly AnyRunner[] = readonly []> = RunnerIdOf<
  Runners[number]
>;

export interface RoleSeatingBase {
  readonly machine?: string | undefined;
  readonly profileHook?: string | undefined;
  readonly manual?: boolean | undefined;
  readonly profile?: Profile | undefined;
  readonly profiles?: readonly [Profile, ...Profile[]] | undefined;
  readonly mode?: RuntimeMode | undefined;
  /** Surface plugin id where `telar attach` opens this role's seat when no `--surface` is given. */
  readonly surface?: string | undefined;
  /** Wake on a new unread reply even without other work. Defaults to false. */
  readonly wakeOnReply?: boolean | undefined;
  /** Role notified first when a seat of this role is stuck; overrides the seating's `onStuckRole`. */
  readonly onStuckRole?: string | undefined;
}

type RoleProfileChoice =
  | { readonly profile?: Profile | undefined; readonly profiles?: never }
  | { readonly profile?: never; readonly profiles: readonly [Profile, ...Profile[]] };

/** How `telar host` seats one role. Unset fields fall back to the seating's own. */
export type RoleSeating<Runners extends readonly AnyRunner[] = readonly []> = Omit<
  RoleSeatingBase,
  "profile" | "profiles"
> &
  RoleProfileChoice &
  RunnerChoice<Runners>;

/** Which runner and typed options `telar host` uses for each role. */
export type Seating<Runners extends readonly AnyRunner[] = readonly []> = RunnerChoice<Runners> & {
  readonly roles?: Readonly<Record<string, RoleSeating<Runners>>> | undefined;
  /** Role notified once when a case becomes stuck; promotes to the person when unset or equal to the stuck role. */
  readonly onStuckRole?: string | undefined;
  /** Outer call deadline in milliseconds for `runner:wake` and `runner:end` (default 60_000, range 1_000..=300_000). */
  readonly wakeTimeoutMs?: number | undefined;
  /** Outer call deadline in milliseconds for `runner:poll` (default 30_000, range 1_000..=300_000). */
  readonly pollTimeoutMs?: number | undefined;
};

interface RuntimeSeating {
  readonly runner?: string | undefined;
  readonly options?: unknown;
  readonly onStuckRole?: string | undefined;
  readonly wakeTimeoutMs?: number | undefined;
  readonly pollTimeoutMs?: number | undefined;
  readonly roles?:
    | Readonly<
        Record<
          string,
          RoleSeatingBase & { readonly runner?: string | undefined; readonly options?: unknown }
        >
      >
    | undefined;
}

function mergeOptions(defaults: unknown, team: unknown): unknown {
  if (team === undefined || defaults === undefined) return team ?? defaults;
  if (
    typeof defaults === "object" &&
    defaults !== null &&
    !Array.isArray(defaults) &&
    typeof team === "object" &&
    team !== null &&
    !Array.isArray(team)
  ) {
    return { ...defaults, ...team };
  }
  return team;
}

function validateRuntimeSeating(seating: RuntimeSeating | undefined): void {
  for (const [role, entry] of Object.entries(seating?.roles ?? {})) {
    if (entry.wakeOnReply !== undefined && typeof entry.wakeOnReply !== "boolean")
      throw new RuntimeError(
        "INVALID_SEATING",
        `seating.roles.${role}.wakeOnReply must be a boolean`,
      );
    if (entry.profile !== undefined && entry.profiles !== undefined) {
      throw new RuntimeError(
        "INVALID_SEATING",
        `seating.roles.${role}: cannot set both profile and profiles`,
      );
    }
    if (
      entry.profiles !== undefined &&
      (!Array.isArray(entry.profiles) || entry.profiles.length === 0)
    ) {
      throw new RuntimeError(
        "INVALID_SEATING",
        `seating.roles.${role}.profiles: must be a non-empty array`,
      );
    }
    if (
      entry.runner !== undefined &&
      (entry.profile !== undefined || entry.profiles !== undefined)
    ) {
      throw new RuntimeError(
        "INVALID_SEATING",
        `seating.roles.${role}: cannot set both runner and profile`,
      );
    }
  }
}

/** The installation's defaults under the team's seating, role by role. */
export function mergeSeating<const Runners extends readonly AnyRunner[] = readonly []>(
  defaults: Seating<Runners> | undefined,
  team: Seating<Runners> | undefined,
): Seating<Runners> | undefined;
export function mergeSeating(
  defaults: RuntimeSeating | undefined,
  team: RuntimeSeating | undefined,
): RuntimeSeating | undefined;
export function mergeSeating(
  defaults: RuntimeSeating | undefined,
  team: RuntimeSeating | undefined,
): RuntimeSeating | undefined {
  validateRuntimeSeating(defaults);
  validateRuntimeSeating(team);
  if (team === undefined || defaults === undefined) return team ?? defaults;
  const roles: Record<
    string,
    RoleSeatingBase & { readonly runner?: string | undefined; readonly options?: unknown }
  > = {
    ...defaults.roles,
  };
  for (const [role, entry] of Object.entries(team.roles ?? {})) {
    const prev = roles[role] ?? {};
    const hasRuntime = entry.profile !== undefined || entry.profiles !== undefined;
    const { runner: _r, options: _o, profile: _p, profiles: _ps, ...restForRuntime } = prev;
    const {
      profile: _p2,
      profiles: _ps2,
      machine: _machine,
      profileHook: _profileHook,
      mode: _m,
      surface: _sf,
      ...noProfile
    } = prev;
    const base = hasRuntime ? restForRuntime : entry.runner !== undefined ? noProfile : prev;
    const options = hasRuntime ? entry.options : mergeOptions(prev.options, entry.options);
    roles[role] = { ...base, ...entry, ...(options !== undefined ? { options } : {}) };
  }
  const options = mergeOptions(defaults.options, team.options);
  const onStuckRole = team.onStuckRole ?? defaults.onStuckRole;
  const wakeTimeoutMs =
    team.wakeTimeoutMs !== undefined ? team.wakeTimeoutMs : defaults.wakeTimeoutMs;
  const pollTimeoutMs =
    team.pollTimeoutMs !== undefined ? team.pollTimeoutMs : defaults.pollTimeoutMs;
  return {
    ...defaults,
    ...team,
    ...(onStuckRole !== undefined ? { onStuckRole } : {}),
    ...(wakeTimeoutMs !== undefined ? { wakeTimeoutMs } : {}),
    ...(pollTimeoutMs !== undefined ? { pollTimeoutMs } : {}),
    ...(options !== undefined ? { options } : {}),
    roles,
  };
}
