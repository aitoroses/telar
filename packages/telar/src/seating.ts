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

export interface SeatingProblem {
  readonly path: string;
  readonly message: string;
  readonly fix: string;
}

type Rec = Readonly<Record<string, unknown>>;

const RUNNERS: ReadonlySet<unknown> = new Set(["bb", "claude", "claude-code"]);
const BINDINGS: ReadonlySet<unknown> = new Set(["all", "scope", "case"]);

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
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

function runnerProblem(path: string, runner: unknown): SeatingProblem[] {
  if (runner === undefined || RUNNERS.has(runner)) return [];
  return [
    {
      path,
      message: `unknown runner ${JSON.stringify(runner)}`,
      fix: 'Use "bb", "claude", or "claude-code".',
    },
  ];
}

export function seatingProblems(seating: unknown): readonly SeatingProblem[] {
  if (seating === undefined) return [];
  if (!isRec(seating)) {
    return [
      { path: "seating", message: "seating must be an object", fix: "Set seating to an object." },
    ];
  }
  const problems = runnerProblem("seating.runner", seating["runner"]);
  const roles = isRec(seating["roles"]) ? seating["roles"] : {};
  for (const [role, entry] of Object.entries(roles)) {
    if (!isRec(entry)) continue;
    problems.push(...runnerProblem(`seating.roles.${role}.runner`, entry["runner"]));
    const binding = entry["binding"];
    if (binding !== undefined && !BINDINGS.has(binding)) {
      problems.push({
        path: `seating.roles.${role}.binding`,
        message: `unknown binding ${JSON.stringify(binding)}`,
        fix: 'Use "all", "scope", or "case".',
      });
    }
  }
  return problems;
}
