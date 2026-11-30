import type {
  AnyRunner,
  ClaudeCodeRunnerId,
  ClaudeCodeRunnerOptions,
  RunnerIdOf,
  RunnerOptionsOf,
} from "./runner.js";

export type SeatBindingChoice = "all" | "scope" | "case";

export type RunnerOptions = Readonly<Record<string, unknown>>;

export type InstalledRunnerChoice<Runners extends readonly AnyRunner[]> =
  Runners[number] extends infer R
    ? R extends AnyRunner
      ? {
          readonly runner: RunnerIdOf<R>;
          readonly options?: RunnerOptionsOf<R> | undefined;
        }
      : never
    : never;

export interface StdRunnerChoice {
  readonly runner: ClaudeCodeRunnerId;
  readonly options?: ClaudeCodeRunnerOptions | undefined;
}

export interface DefaultRunnerChoice {
  readonly runner?: undefined;
  readonly options?: ClaudeCodeRunnerOptions | undefined;
}

export type RunnerChoice<Runners extends readonly AnyRunner[] = readonly []> =
  | StdRunnerChoice
  | InstalledRunnerChoice<Runners>
  | DefaultRunnerChoice;

export type SeatRunner<Runners extends readonly AnyRunner[] = readonly []> =
  | ClaudeCodeRunnerId
  | RunnerIdOf<Runners[number]>;

export interface RoleSeatingBase {
  readonly binding?: SeatBindingChoice | undefined;
  readonly manual?: boolean | undefined;
}

/** How `telar host` seats one role. Unset fields fall back to the seating's own. */
export type RoleSeating<Runners extends readonly AnyRunner[] = readonly []> = RoleSeatingBase &
  RunnerChoice<Runners>;

/** Which runner and typed options `telar host` uses for each role. */
export type Seating<Runners extends readonly AnyRunner[] = readonly []> = RunnerChoice<Runners> & {
  readonly roles?: Readonly<Record<string, RoleSeating<Runners>>> | undefined;
};

interface RuntimeRoleSeating {
  readonly binding?: SeatBindingChoice | undefined;
  readonly manual?: boolean | undefined;
  readonly runner?: string | undefined;
  readonly options?: unknown;
}

interface RuntimeSeating {
  readonly runner?: string | undefined;
  readonly options?: unknown;
  readonly roles?: Readonly<Record<string, RuntimeRoleSeating>> | undefined;
}

function isObj(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function mergeOptions(defaults: unknown, team: unknown): unknown {
  if (team === undefined || defaults === undefined) return team ?? defaults;
  if (isObj(defaults) && isObj(team)) return { ...defaults, ...team };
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
  const roles: Record<string, RuntimeRoleSeating> = { ...defaults.roles };
  for (const [role, entry] of Object.entries(team.roles ?? {})) {
    const base = roles[role];
    const options = mergeOptions(base?.options, entry.options);
    roles[role] = { ...base, ...entry, ...(options !== undefined ? { options } : {}) };
  }
  const options = mergeOptions(defaults.options, team.options);
  return { ...defaults, ...team, ...(options !== undefined ? { options } : {}), roles };
}
