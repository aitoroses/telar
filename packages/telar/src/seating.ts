import type { AnyRunner, RunnerIdOf, RunnerOptionsOf } from "./runner.js";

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
  readonly manual?: boolean | undefined;
}

/** How `telar host` seats one role. Unset fields fall back to the seating's own. */
export type RoleSeating<Runners extends readonly AnyRunner[] = readonly []> = RoleSeatingBase &
  RunnerChoice<Runners>;

/** Stuck-seat backoff and supervisor-notification settings under `Seating.stuck`. */
export interface StuckSeating {
  readonly notifyRole?: string | undefined;
  /** Non-empty, non-decreasing positive millisecond delays (capped at the last entry). */
  readonly backoffMs?: readonly number[] | undefined;
}

/** Which runner and typed options `telar host` uses for each role. */
export type Seating<Runners extends readonly AnyRunner[] = readonly []> = RunnerChoice<Runners> & {
  readonly roles?: Readonly<Record<string, RoleSeating<Runners>>> | undefined;
  readonly stuck?: StuckSeating | undefined;
};

interface RuntimeSeating {
  readonly runner?: string | undefined;
  readonly options?: unknown;
  readonly roles?:
    | Readonly<
        Record<
          string,
          RoleSeatingBase & { readonly runner?: string | undefined; readonly options?: unknown }
        >
      >
    | undefined;
  readonly stuck?: StuckSeating | undefined;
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
  if (team === undefined || defaults === undefined) return team ?? defaults;
  const roles: Record<
    string,
    RoleSeatingBase & { readonly runner?: string | undefined; readonly options?: unknown }
  > = {
    ...defaults.roles,
  };
  for (const [role, entry] of Object.entries(team.roles ?? {})) {
    const options = mergeOptions(roles[role]?.options, entry.options);
    roles[role] = { ...roles[role], ...entry, ...(options !== undefined ? { options } : {}) };
  }
  const options = mergeOptions(defaults.options, team.options);
  const stuck =
    defaults.stuck !== undefined && team.stuck !== undefined
      ? { ...defaults.stuck, ...team.stuck }
      : (team.stuck ?? defaults.stuck);
  return {
    ...defaults,
    ...team,
    ...(options !== undefined ? { options } : {}),
    roles,
    ...(stuck !== undefined ? { stuck } : {}),
  };
}
