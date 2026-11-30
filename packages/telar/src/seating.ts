export type SeatRunner = "bb" | "claude" | "claude-code";

export type SeatBindingChoice = "all" | "scope" | "case";

/** How `telar host` seats one role. Unset fields fall back to the seating's own. */
export interface RoleSeating {
  readonly binding?: SeatBindingChoice;
  readonly manual?: boolean;
  readonly threadId?: string;
  readonly runner?: SeatRunner;
  readonly provider?: string;
  readonly model?: string;
  readonly effort?: string;
  readonly options?: readonly string[];
}

/** Which runner, binary, provider, model and effort `telar host` spawns for each role. */
export interface Seating {
  readonly runner?: SeatRunner;
  readonly bbBin?: string;
  readonly claudeBin?: string;
  readonly project?: string;
  readonly parentThread?: string;
  readonly environment?: string;
  readonly provider?: string;
  readonly model?: string;
  readonly effort?: string;
  readonly options?: readonly string[];
  readonly roles?: Readonly<Record<string, RoleSeating>>;
}

/** The installation's defaults under the team's seating, role by role. */
export function mergeSeating(
  defaults: Seating | undefined,
  team: Seating | undefined,
): Seating | undefined {
  if (team === undefined || defaults === undefined) return team ?? defaults;
  const roles: Record<string, RoleSeating> = { ...defaults.roles };
  for (const [role, entry] of Object.entries(team.roles ?? {})) {
    roles[role] = { ...roles[role], ...entry };
  }
  return { ...defaults, ...team, roles };
}
