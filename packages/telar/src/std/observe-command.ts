import { defineObserver, ObserverError, type Observed, type Observer } from "../observer.js";
import type { StandardSchema, StandardSchemaIssue } from "../standard-schema.js";

/** One command: a granted executable, its arguments, and a working directory inside the checkout. */
export interface CommandEntry {
  readonly executable: string;
  readonly args?: readonly string[];
  readonly cwd?: string;
}

/** A command, or a table of commands chosen by the check's `repo` or `project`. */
export type CommandParams =
  | CommandEntry
  | {
      readonly byRepo: Readonly<Record<string, CommandEntry>>;
      readonly repo?: string;
      readonly cwd?: string;
    }
  | {
      readonly byProject: Readonly<Record<string, CommandEntry>>;
      readonly project?: string;
      readonly cwd?: string;
    };

export const COMMAND_OBSERVER_ID = "telar.std/observe/command/1";

type Issues = readonly StandardSchemaIssue[];

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

type Parsed<T> = { readonly value: T } | { readonly issues: Issues };

function parseEntry(raw: unknown, path: readonly string[]): Parsed<CommandEntry> {
  if (!isRec(raw)) return { issues: [{ path, message: "a command entry must be an object" }] };
  const { executable, args, cwd } = raw;
  if (typeof executable !== "string" || executable.length === 0) {
    return {
      issues: [{ path: [...path, "executable"], message: "executable must be a non-empty string" }],
    };
  }
  const list = Array.isArray(args) ? args.filter((a): a is string => typeof a === "string") : [];
  if (args !== undefined && (!Array.isArray(args) || list.length !== args.length)) {
    return { issues: [{ path: [...path, "args"], message: "args must be a list of strings" }] };
  }
  if (cwd !== undefined && typeof cwd !== "string") {
    return { issues: [{ path: [...path, "cwd"], message: "cwd must be a string" }] };
  }
  return {
    value: {
      executable,
      ...(args === undefined ? {} : { args: list }),
      ...(typeof cwd === "string" ? { cwd } : {}),
    },
  };
}

function parseTable(raw: unknown, key: string): Parsed<Readonly<Record<string, CommandEntry>>> {
  if (!isRec(raw))
    return { issues: [{ path: [key], message: `${key} must be an object of command entries` }] };
  const table: Record<string, CommandEntry> = {};
  for (const [name, entry] of Object.entries(raw)) {
    const parsed = parseEntry(entry, [key, name]);
    if ("issues" in parsed) return parsed;
    table[name] = parsed.value;
  }
  return { value: table };
}

function optionalString(
  raw: Readonly<Record<string, unknown>>,
  key: string,
): Parsed<{ readonly [k: string]: string }> {
  const value = raw[key];
  if (value === undefined) return { value: {} };
  return typeof value === "string"
    ? { value: { [key]: value } }
    : { issues: [{ path: [key], message: `${key} must be a string` }] };
}

function parseParams(raw: unknown): Parsed<CommandParams> {
  if (!isRec(raw)) return { issues: [{ path: [], message: "params must be an object" }] };
  const cwd = optionalString(raw, "cwd");
  if ("issues" in cwd) return cwd;
  if ("byRepo" in raw) {
    const table = parseTable(raw["byRepo"], "byRepo");
    const repo = optionalString(raw, "repo");
    if ("issues" in table) return table;
    if ("issues" in repo) return repo;
    return { value: { byRepo: table.value, ...repo.value, ...cwd.value } };
  }
  if ("byProject" in raw) {
    const table = parseTable(raw["byProject"], "byProject");
    const project = optionalString(raw, "project");
    if ("issues" in table) return table;
    if ("issues" in project) return project;
    return { value: { byProject: table.value, ...project.value, ...cwd.value } };
  }
  return parseEntry(raw, []);
}

const params: StandardSchema<CommandParams> = {
  "~standard": { version: 1, vendor: "telar.std", validate: parseParams },
};

function lookup(
  table: Readonly<Record<string, CommandEntry>>,
  key: "repo" | "project",
  given: string | undefined,
  args: Readonly<Record<string, unknown>>,
): CommandEntry {
  const name = given ?? args[key];
  const tableKey = key === "repo" ? "byRepo" : "byProject";
  if (typeof name !== "string") {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      `missing string "${key}" for ${tableKey} lookup`,
    );
  }
  const entry = table[name];
  if (entry === undefined) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      `no observer entry in ${tableKey} for "${name}"`,
    );
  }
  return entry;
}

function selectEntry(p: CommandParams, args: Readonly<Record<string, unknown>>): CommandEntry {
  if ("byRepo" in p) {
    const entry = lookup(p.byRepo, "repo", p.repo, args);
    return entry.cwd === undefined && p.cwd !== undefined ? { ...entry, cwd: p.cwd } : entry;
  }
  if ("byProject" in p) {
    const entry = lookup(p.byProject, "project", p.project, args);
    return entry.cwd === undefined && p.cwd !== undefined ? { ...entry, cwd: p.cwd } : entry;
  }
  return p;
}

/**
 * Reads `{ ok, evidence? }` from stdout. Empty stdout, `ok: null`, and a reply that is not an object
 * (such as `[1]`) read as "not yet", as the Rust observer did. Evidence that is present must be an object.
 */
function parseReply(stdout: string): Observed {
  const text = stdout.trim();
  if (text.length === 0) return { ok: null };
  let reply: unknown;
  try {
    reply = JSON.parse(text);
  } catch {
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", "invalid observer JSON");
  }
  const ok = isRec(reply) ? reply["ok"] : undefined;
  if (ok === null || ok === undefined) return { ok: null };
  if (typeof ok !== "boolean") {
    throw new ObserverError(
      "INVALID_OBSERVER_RESPONSE",
      'observer reply "ok" must be boolean or null',
    );
  }
  const evidence = isRec(reply) ? reply["evidence"] : undefined;
  if (evidence === undefined || evidence === null) return { ok };
  if (!isRec(evidence)) {
    throw new ObserverError(
      "INVALID_OBSERVER_RESPONSE",
      'observer reply "evidence" must be an object',
    );
  }
  return { ok, evidence };
}

/**
 * std's command observer, written on the public SDK like any installation's observer.
 * It runs one granted executable with `{ check, args, roots }` on stdin and reads `{ ok, evidence? }` from stdout.
 */
export const commandObserver: Observer<typeof COMMAND_OBSERVER_ID, CommandParams> = defineObserver({
  id: COMMAND_OBSERVER_ID,
  params,
  observe: ({ check, args, params: p }, powers) => {
    const entry = selectEntry(p, args);
    const out = powers.process({
      executable: entry.executable,
      args: entry.args ?? [],
      stdin: JSON.stringify({ check, args, roots: powers.roots }),
      ...(entry.cwd !== undefined ? { cwd: entry.cwd } : {}),
    });
    if (out.exitCode !== 0) {
      throw new ObserverError(
        "OBSERVER_COMMAND_FAILED",
        `observer command exited ${String(out.exitCode)}: ${out.stderr.trim()}`,
      );
    }
    return parseReply(out.stdout);
  },
});
