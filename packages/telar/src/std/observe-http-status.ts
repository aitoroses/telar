import {
  defineObserver,
  ObserverError,
  type Evidence,
  type Observed,
  type Observer,
} from "../observer.js";
import type { StandardSchema, StandardSchemaIssue } from "../standard-schema.js";

/** One HTTP endpoint check: URL, expected status, optional JSON version field and bearer secret. */
export interface HttpStatusEntry {
  readonly url: string;
  readonly expectStatus: number;
  readonly versionField?: string;
  readonly head?: string;
  readonly secretRef?: string;
}

/** Direct endpoint config or a table keyed by the check's `project` or `repo`. */
export type HttpStatusParams =
  | HttpStatusEntry
  | {
      readonly byProject: Readonly<Record<string, HttpStatusEntry>>;
      readonly project?: string;
      readonly head?: string;
      readonly secretRef?: string;
    }
  | {
      readonly byRepo: Readonly<Record<string, HttpStatusEntry>>;
      readonly repo?: string;
      readonly head?: string;
      readonly secretRef?: string;
    };

export const HTTP_STATUS_OBSERVER_ID = "telar.std/observe/http-status/1";

type Issues = readonly StandardSchemaIssue[];
type Parsed<T> = { readonly value: T } | { readonly issues: Issues };

const isRec = (value: unknown): value is Readonly<Record<string, unknown>> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const nonEmpty = (value: unknown): string | undefined =>
  typeof value === "string" && value.length > 0 ? value : undefined;

function validHttpUrl(raw: unknown): raw is string {
  if (typeof raw !== "string") return false;
  const rest = raw.startsWith("https://")
    ? raw.slice(8)
    : raw.startsWith("http://")
      ? raw.slice(7)
      : undefined;
  if (rest === undefined || rest.length === 0) return false;
  const slash = rest.indexOf("/");
  const query = rest.indexOf("?");
  const end =
    slash === -1
      ? query === -1
        ? rest.length
        : query
      : query === -1
        ? slash
        : Math.min(slash, query);
  return end > 0;
}

function optStr(
  raw: Readonly<Record<string, unknown>>,
  key: string,
  path: readonly string[],
): Parsed<{ readonly [k: string]: string }> {
  const value = raw[key];
  if (value === undefined) return { value: {} };
  return typeof value === "string"
    ? { value: { [key]: value } }
    : { issues: [{ path: [...path, key], message: `${key} must be a string` }] };
}

const ENV_SECRET_REF_RE = /^env:[A-Za-z_][A-Za-z0-9_]*$/;
const GITHUB_TOKEN_SECRET_REF = "github:token";

function optSecretRef(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly secretRef?: string }> {
  const value = raw["secretRef"];
  if (value === undefined) return { value: {} };
  if (
    typeof value === "string" &&
    (value === GITHUB_TOKEN_SECRET_REF || ENV_SECRET_REF_RE.test(value))
  ) {
    return { value: { secretRef: value } };
  }
  return {
    issues: [
      {
        path: [...path, "secretRef"],
        message: 'secretRef must be "env:NAME" or "github:token"',
      },
    ],
  };
}

function parseEntry(raw: unknown, path: readonly string[]): Parsed<HttpStatusEntry> {
  if (!isRec(raw)) return { issues: [{ path, message: "an http-status entry must be an object" }] };
  const { url, expectStatus } = raw;
  if (!validHttpUrl(url)) {
    return {
      issues: [{ path: [...path, "url"], message: "url must start with http:// or https://" }],
    };
  }
  if (
    typeof expectStatus !== "number" ||
    !Number.isInteger(expectStatus) ||
    expectStatus < 100 ||
    expectStatus > 599
  ) {
    return {
      issues: [
        { path: [...path, "expectStatus"], message: "expectStatus must be an integer 100..=599" },
      ],
    };
  }
  const vf = optStr(raw, "versionField", path);
  const head = optStr(raw, "head", path);
  const sec = optSecretRef(raw, path);
  if ("issues" in vf) return vf;
  if ("issues" in head) return head;
  if ("issues" in sec) return sec;
  return { value: { url, expectStatus, ...vf.value, ...head.value, ...sec.value } };
}

function parseTable(raw: unknown, key: string): Parsed<Readonly<Record<string, HttpStatusEntry>>> {
  if (!isRec(raw))
    return {
      issues: [{ path: [key], message: `${key} must be an object of http-status entries` }],
    };
  const table: Record<string, HttpStatusEntry> = {};
  for (const [name, entry] of Object.entries(raw)) {
    const parsed = parseEntry(entry, [key, name]);
    if ("issues" in parsed) return parsed;
    table[name] = parsed.value;
  }
  return { value: table };
}

function parseParams(raw: unknown): Parsed<HttpStatusParams> {
  if (!isRec(raw)) return { issues: [{ path: [], message: "params must be an object" }] };
  const head = optStr(raw, "head", []);
  const sec = optSecretRef(raw, []);
  if ("issues" in head) return head;
  if ("issues" in sec) return sec;
  if ("byProject" in raw) {
    const table = parseTable(raw["byProject"], "byProject");
    const project = optStr(raw, "project", []);
    if ("issues" in table) return table;
    if ("issues" in project) return project;
    return { value: { byProject: table.value, ...project.value, ...head.value, ...sec.value } };
  }
  if ("byRepo" in raw) {
    const table = parseTable(raw["byRepo"], "byRepo");
    const repo = optStr(raw, "repo", []);
    if ("issues" in table) return table;
    if ("issues" in repo) return repo;
    return { value: { byRepo: table.value, ...repo.value, ...head.value, ...sec.value } };
  }
  return parseEntry(raw, []);
}

const params: StandardSchema<HttpStatusParams> = {
  "~standard": { version: 1, vendor: "telar.std", validate: parseParams },
};

function lookup(
  table: Readonly<Record<string, HttpStatusEntry>>,
  key: "project" | "repo",
  given: string | undefined,
  args: Readonly<Record<string, unknown>>,
): HttpStatusEntry {
  const name = given ?? args[key];
  const tableKey = key === "project" ? "byProject" : "byRepo";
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

function selectEntry(
  p: HttpStatusParams,
  args: Readonly<Record<string, unknown>>,
): HttpStatusEntry {
  if ("byProject" in p) return lookup(p.byProject, "project", p.project, args);
  if ("byRepo" in p) return lookup(p.byRepo, "repo", p.repo, args);
  return p;
}

function checkVersionField(body: string, field: string, expectedHead: string): boolean | null {
  let doc: unknown;
  try {
    doc = JSON.parse(body);
  } catch (err) {
    throw new ObserverError(
      "INVALID_OBSERVER_RESPONSE",
      `expected JSON body for versionField "${field}": ${String(err)}`,
    );
  }
  let cur: unknown = doc;
  for (const segment of field.split(".")) {
    if (!isRec(cur) || !(segment in cur)) return null;
    cur = cur[segment];
  }
  return cur === expectedHead ? true : null;
}

/**
 * std's http-status observer, written on the public SDK over `powers.network`.
 * Performs a GET request, checks `expectStatus`, and optionally matches `versionField` to `head`.
 */
export const httpStatusObserver: Observer<typeof HTTP_STATUS_OBSERVER_ID, HttpStatusParams> =
  defineObserver({
    id: HTTP_STATUS_OBSERVER_ID,
    params,
    observe: ({ args, params: p }, powers): Observed => {
      const entry = selectEntry(p, args);
      const versionField = nonEmpty(entry.versionField);
      let expectedHead: string | undefined;
      if (versionField !== undefined) {
        expectedHead = nonEmpty(entry.head) ?? nonEmpty(p.head) ?? nonEmpty(args["head"]);
        if (expectedHead === undefined) {
          throw new ObserverError(
            "INVALID_OBSERVER_PARAMS",
            'versionField requires a non-empty "head" value',
          );
        }
      }
      const secretRef = nonEmpty(entry.secretRef) ?? nonEmpty(p.secretRef);
      const resp = powers.network({
        url: entry.url,
        method: "GET",
        headers: { "User-Agent": "telar-std" },
        ...(secretRef !== undefined ? { bearerSecret: secretRef } : {}),
      });
      const evidence: Evidence = {
        refs: [{ kind: "http", url: entry.url }],
        status: resp.status,
      };
      if (resp.status !== entry.expectStatus) return { ok: false, evidence };
      if (versionField !== undefined && expectedHead !== undefined) {
        const matched = checkVersionField(resp.body, versionField, expectedHead);
        return matched === true ? { ok: true, evidence } : { ok: null };
      }
      return { ok: true, evidence };
    },
  });
