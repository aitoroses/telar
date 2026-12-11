import {
  bindQuery,
  decodeQueryRows,
  issueText,
  type Query,
  type QueryArgInput,
  type QueryArgs,
} from "./query.js";
import { bindView, decodeViewRows, isViewDeclaration } from "./view.js";
import type { InstanceCaseStatus, Read, ReadSeatsFilter } from "./read.js";
import type { ShowCase, ShowSeat } from "./show.js";
import type { FilesGrantMode } from "./types.js";

export interface WorldProcessRequest {
  readonly executable: string;
  readonly args?: readonly string[];
  readonly stdin?: string;
  readonly env?: Readonly<Record<string, string>>;
  readonly cwd?: string;
  readonly timeoutMs?: number;
}

export interface WorldProcessResult {
  readonly exitCode: number;
  readonly stdout: string;
  readonly stderr: string;
  readonly startedAt: string;
  readonly endedAt: string;
}

export type WorldHttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD";

export interface WorldNetworkRequest {
  readonly url: string;
  readonly method?: WorldHttpMethod;
  readonly headers?: Readonly<Record<string, string>>;
  readonly body?: string;
  /** Secret reference ("env:NAME" for HTTPS or loopback HTTP, or "github:token" for https://api.github.com from observers, actions, and install:warn), resolved in Rust after grant checks. */
  readonly bearerSecret?: string;
  readonly timeoutMs?: number;
}

export interface WorldNetworkResponse {
  readonly status: number;
  /** Lowercased header names; repeated headers (except set-cookie) are joined with ", ". */
  readonly headers: Readonly<Record<string, string>>;
  readonly body: string;
  readonly startedAt: string;
  readonly endedAt: string;
}

/**
 * Root-scoped filesystem containment over granted directories.
 *
 * Enforces lexical traversal rejection (`..`, absolute paths, control characters) and
 * symlink rejection across the root base, root path components, and descendant paths.
 * `removeDir` uses handle-relative `openat`/`O_NOFOLLOW`/`unlinkat` traversal throughout,
 * refuses to delete the granted root itself, and unlinks inner symlinks without following them.
 */
export interface WorldFilesPower {
  readonly read: (root: string, path: string) => string | undefined;
  readonly write: (root: string, path: string, content: string) => void;
  readonly remove: (root: string, path: string) => boolean;
  readonly removeDir: (root: string, path: string) => boolean;
  readonly mode?: (root: string) => FilesGrantMode | undefined;
}

export interface FakeFilesInput {
  readonly roots?: Readonly<Record<string, Readonly<Record<string, string>>>>;
  readonly readOnly?: readonly string[];
}

export interface WorldPowers {
  readonly process: (req: WorldProcessRequest) => WorldProcessResult;
  readonly files: WorldFilesPower;
  readonly network: (req: WorldNetworkRequest) => WorldNetworkResponse;
  readonly read: Read;
  /** Absolute path of `config` and of each root granted under `roster.grants[<namespace>].roots`. */
  readonly roots: Readonly<Record<string, string>>;
}

export class PowerError extends Error {
  override readonly name: string = "PowerError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function callBridge(
  globalName: string,
  missingMessage: string,
  req: unknown,
): Readonly<Record<string, unknown>> {
  const bridge: unknown = Reflect.get(globalThis, globalName);
  if (typeof bridge !== "function") {
    throw new PowerError("GRANT_REFUSED", missingMessage);
  }
  const rawReply: unknown = Reflect.apply(bridge, undefined, [JSON.stringify(req)]);
  if (typeof rawReply !== "string") {
    throw new PowerError("POWER_ERROR", `host ${globalName} bridge returned a non-string reply`);
  }
  const parsed: unknown = JSON.parse(rawReply);
  if (!isRec(parsed)) {
    throw new PowerError("POWER_ERROR", `host ${globalName} bridge returned invalid JSON`);
  }
  if (parsed["ok"] !== true) {
    const code = typeof parsed["code"] === "string" ? parsed["code"] : "POWER_ERROR";
    const message =
      typeof parsed["message"] === "string" ? parsed["message"] : `${globalName} call failed`;
    throw new PowerError(code, message);
  }
  return parsed;
}

function readTiming(parsed: Readonly<Record<string, unknown>>): {
  readonly startedAt: string;
  readonly endedAt: string;
} {
  const startedAt = parsed["startedAt"];
  const endedAt = parsed["endedAt"];
  if (typeof startedAt !== "string" || !startedAt || typeof endedAt !== "string" || !endedAt) {
    throw new PowerError("POWER_ERROR", "host power reply requires non-empty startedAt/endedAt");
  }
  return { startedAt, endedAt };
}

function readHeaders(raw: unknown): Readonly<Record<string, string>> {
  if (!isRec(raw)) return {};
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw)) {
    if (typeof v === "string") out[k.toLowerCase()] = v;
  }
  return out;
}

const hostRead = (request: Readonly<Record<string, unknown>>): unknown =>
  callBridge(
    "__telar_read",
    'read is not granted; declare capabilities: ["read"] and grant read or instances in roster.grants[<namespace>]',
    request,
  )["value"];

const hasStrings = (v: Readonly<Record<string, unknown>>, keys: readonly string[]): boolean =>
  keys.every((k) => typeof v[k] === "string");

function isShowCase(v: unknown): v is ShowCase {
  return isRec(v) && hasStrings(v, ["id", "protocol", "state", "phase"]) && isRec(v["data"]);
}

function isShowSeat(v: unknown): v is ShowSeat {
  return isRec(v) && hasStrings(v, ["id", "role", "phase"]) && isRec(v["binding"]);
}

const isInstanceCasePhase = (v: unknown): v is "open" | "closed" | "cancelled" =>
  v === "open" || v === "closed" || v === "cancelled";

function isInstanceCaseStatus(v: unknown): v is InstanceCaseStatus {
  if (!isRec(v) || typeof v["exists"] !== "boolean") return false;
  if (v["phase"] !== undefined && !isInstanceCasePhase(v["phase"])) return false;
  if (v["state"] !== undefined && typeof v["state"] !== "string") return false;
  if (
    v["waitingOn"] !== undefined &&
    (!Array.isArray(v["waitingOn"]) || !v["waitingOn"].every((s) => typeof s === "string"))
  ) {
    return false;
  }
  return true;
}

function readReply<T>(value: unknown, guard: (v: unknown) => v is T): readonly T[] {
  if (Array.isArray(value) && value.every(guard)) return value;
  throw new PowerError("POWER_ERROR", "host read bridge returned an unexpected value");
}

const HOST_READ: Read = Object.freeze({
  case: (id: string): ShowCase | undefined => {
    const value = hostRead({ op: "case", id });
    return value === null ? undefined : readReply([value], isShowCase)[0];
  },
  lineage: (id: string) => readReply(hostRead({ op: "lineage", id }), isShowCase),
  seats: (filter: ReadSeatsFilter = {}) =>
    readReply(
      hostRead({
        op: "seats",
        ...(filter.role !== undefined ? { role: filter.role } : {}),
        ...(filter.eligibleFor !== undefined ? { eligibleFor: filter.eligibleFor } : {}),
      }),
      isShowSeat,
    ),
  query: <Row, A extends QueryArgs>(query: Query<Row, A>, args: QueryArgInput<A>) => {
    const view = isViewDeclaration(query);
    const bound = view ? bindView(query, args) : bindQuery(query, args);
    if (!bound.ok) {
      throw new PowerError("INVALID_QUERY_ARGS", bound.issues.map(issueText).join("; "));
    }
    const raw = hostRead({ op: "query", sql: bound.sql, params: bound.params });
    return view ? decodeViewRows(query, raw) : decodeQueryRows(query, raw);
  },
  rules: (): unknown => {
    const value = hostRead({ op: "rules" });
    if (isRec(value)) return value;
    throw new PowerError("POWER_ERROR", "host read bridge returned an unexpected value");
  },
  instanceCase: (instance: string, caseId: string): InstanceCaseStatus => {
    const value = hostRead({ op: "instanceCase", instance, caseId });
    if (isInstanceCaseStatus(value)) return value;
    throw new PowerError("POWER_ERROR", "host read bridge returned an unexpected value");
  },
});

/** The host grants each call under `roster.grants[<namespace>]` of the piece it is calling. */
function hostRoots(): Readonly<Record<string, string>> {
  const bridge: unknown = Reflect.get(globalThis, "__telar_roots");
  if (typeof bridge !== "function") {
    return Object.freeze({});
  }
  const raw: unknown = Reflect.apply(bridge, undefined, []);
  const parsed: unknown = typeof raw === "string" ? JSON.parse(raw) : undefined;
  if (!isRec(parsed)) {
    throw new PowerError("POWER_ERROR", "host roots bridge returned invalid JSON");
  }
  const roots: Record<string, string> = {};
  for (const [name, path] of Object.entries(parsed)) {
    if (typeof path !== "string") {
      throw new PowerError("POWER_ERROR", `host root ${name} is not a path`);
    }
    roots[name] = path;
  }
  return Object.freeze(roots);
}

const FILES_UNGRANTED =
  'files power is not granted; declare capabilities: ["files"] and grant the root in roster.grants';

const HOST_FILES: WorldFilesPower = Object.freeze({
  read(root: string, path: string): string | undefined {
    const parsed = callBridge("__telar_files", FILES_UNGRANTED, { op: "read", root, path });
    const content = parsed["content"];
    if (content === null) return undefined;
    if (typeof content === "string") return content;
    throw new PowerError("POWER_ERROR", "host files bridge returned a non-string content");
  },
  write(root: string, path: string, content: string): void {
    callBridge("__telar_files", FILES_UNGRANTED, { op: "write", root, path, content });
  },
  remove(root: string, path: string): boolean {
    const parsed = callBridge("__telar_files", FILES_UNGRANTED, { op: "remove", root, path });
    const removed = parsed["removed"];
    if (typeof removed === "boolean") return removed;
    throw new PowerError("POWER_ERROR", "host files bridge returned a non-boolean removed");
  },
  removeDir(root: string, path: string): boolean {
    const parsed = callBridge("__telar_files", FILES_UNGRANTED, { op: "removeDir", root, path });
    const removed = parsed["removed"];
    if (typeof removed === "boolean") return removed;
    throw new PowerError("POWER_ERROR", "host files bridge returned a non-boolean removed");
  },
  mode(root: string): FilesGrantMode | undefined {
    const mode = callBridge("__telar_files", FILES_UNGRANTED, { op: "mode", root })["mode"];
    if (mode === null) return undefined;
    if (mode === "read" || mode === "read-write") return mode;
    throw new PowerError("POWER_ERROR", "host files bridge returned an invalid mode");
  },
});

function hasControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}

function normalizeFakeRelPath(path: string): string {
  if (path.length === 0 || path.startsWith("/") || hasControlChar(path)) {
    throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${path}`);
  }
  const parts: string[] = [];
  for (const seg of path.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${path}`);
    }
    parts.push(seg);
  }
  if (parts.length === 0) {
    throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${path}`);
  }
  return parts.join("/");
}

export function fakeFiles(input: FakeFilesInput = {}): WorldFilesPower {
  const restricted = input.roots !== undefined;
  const store = new Map<string, Map<string, string>>();
  if (input.roots !== undefined) {
    for (const [root, files] of Object.entries(input.roots)) {
      const entries = new Map<string, string>();
      for (const [rel, content] of Object.entries(files)) {
        entries.set(normalizeFakeRelPath(rel), content);
      }
      store.set(root, entries);
    }
  }
  const readOnly = new Set<string>(["config", ...(input.readOnly ?? [])]);
  const rootMap = (root: string, write: boolean): Map<string, string> => {
    let entries = store.get(root);
    if (entries === undefined) {
      if (restricted) {
        throw new PowerError("GRANT_REFUSED", `root ${JSON.stringify(root)} is not granted`);
      }
      entries = new Map<string, string>();
      store.set(root, entries);
    }
    if (write && readOnly.has(root)) {
      throw new PowerError("GRANT_REFUSED", `root ${JSON.stringify(root)} is read-only`);
    }
    return entries;
  };
  return Object.freeze({
    read(root: string, path: string): string | undefined {
      return rootMap(root, false).get(normalizeFakeRelPath(path));
    },
    write(root: string, path: string, content: string): void {
      rootMap(root, true).set(normalizeFakeRelPath(path), content);
    },
    remove(root: string, path: string): boolean {
      return rootMap(root, true).delete(normalizeFakeRelPath(path));
    },
    removeDir(root: string, path: string): boolean {
      const entries = rootMap(root, true);
      const prefix = normalizeFakeRelPath(path);
      if (entries.has(prefix)) {
        throw new PowerError("FILES_ERROR", `not a directory under granted root: ${path}`);
      }
      const dirPrefix = `${prefix}/`;
      let removed = false;
      for (const key of entries.keys()) {
        if (key.startsWith(dirPrefix)) {
          entries.delete(key);
          removed = true;
        }
      }
      return removed;
    },
    mode(root: string): FilesGrantMode | undefined {
      if (restricted && !store.has(root)) return undefined;
      return readOnly.has(root) ? "read" : "read-write";
    },
  });
}

export function hostWorldPowers(): WorldPowers {
  return Object.freeze({
    files: HOST_FILES,
    read: HOST_READ,
    get roots(): Readonly<Record<string, string>> {
      return hostRoots();
    },
    process(req: WorldProcessRequest): WorldProcessResult {
      const parsed = callBridge(
        "__telar_process",
        `process power for ${JSON.stringify(req.executable)} is not granted; declare capabilities: ["process"] and grant the executable in roster.grants`,
        req,
      );
      const exitCode = typeof parsed["exitCode"] === "number" ? parsed["exitCode"] : 1;
      const stdout = typeof parsed["stdout"] === "string" ? parsed["stdout"] : "";
      const stderr = typeof parsed["stderr"] === "string" ? parsed["stderr"] : "";
      return { exitCode, stdout, stderr, ...readTiming(parsed) };
    },
    network(req: WorldNetworkRequest): WorldNetworkResponse {
      const parsed = callBridge(
        "__telar_network",
        `network power for ${JSON.stringify(req.url)} is not granted; declare capabilities: ["network"] and grant the origin in roster.grants`,
        req,
      );
      const status = parsed["status"];
      if (typeof status !== "number" || !Number.isInteger(status) || status < 100 || status > 599) {
        throw new PowerError("POWER_ERROR", "network reply requires an HTTP status 100..=599");
      }
      const body = typeof parsed["body"] === "string" ? parsed["body"] : "";
      return { status, headers: readHeaders(parsed["headers"]), body, ...readTiming(parsed) };
    },
  });
}
