export type SeatRunner = string;

export type SeatBindingChoice = "all" | "scope" | "case";

export type RunnerOptions = Readonly<Record<string, unknown>>;

/** How `telar host` seats one role. Unset fields fall back to the seating's own. */
export interface RoleSeating {
  readonly binding?: SeatBindingChoice;
  readonly manual?: boolean;
  readonly threadId?: string;
  readonly runner?: SeatRunner;
  readonly options?: RunnerOptions;
  readonly provider?: string;
  readonly model?: string;
  readonly effort?: string;
}

/** Which runner and options `telar host` uses for each role. */
export interface Seating {
  readonly runner?: SeatRunner;
  readonly options?: RunnerOptions;
  readonly bbBin?: string;
  readonly project?: string;
  readonly parentThread?: string;
  readonly environment?: string;
  readonly provider?: string;
  readonly model?: string;
  readonly effort?: string;
  readonly roles?: Readonly<Record<string, RoleSeating>>;
}

function mergeOptions(
  defaults: RunnerOptions | undefined,
  team: RunnerOptions | undefined,
): RunnerOptions | undefined {
  if (team === undefined || defaults === undefined) return team ?? defaults;
  return { ...defaults, ...team };
}

/** The installation's defaults under the team's seating, role by role. */
export function mergeSeating(
  defaults: Seating | undefined,
  team: Seating | undefined,
): Seating | undefined {
  if (team === undefined || defaults === undefined) return team ?? defaults;
  const roles: Record<string, RoleSeating> = { ...defaults.roles };
  for (const [role, entry] of Object.entries(team.roles ?? {})) {
    const base = roles[role];
    const options = mergeOptions(base?.options, entry.options);
    roles[role] = { ...base, ...entry, ...(options !== undefined ? { options } : {}) };
  }
  const options = mergeOptions(defaults.options, team.options);
  return { ...defaults, ...team, ...(options !== undefined ? { options } : {}), roles };
}
