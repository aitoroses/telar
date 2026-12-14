import type { ConversationItem } from "../conversation.js";
import { parseIsoUtc } from "../iso.js";

export interface ClaudeUsage {
  readonly input: number;
  readonly output: number;
  readonly cacheRead?: number | undefined;
  readonly cacheWrite?: number | undefined;
  readonly cacheWrite1h?: number | undefined;
  readonly thought?: number | undefined;
}
export interface ClaudeMessage {
  readonly model: string | undefined;
  readonly usage: ClaudeUsage;
}
export interface ClaudeInterval {
  readonly afterMs: number;
  readonly throughMs: number;
  readonly priorLines: number;
  readonly cwd: string;
}

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const isCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const SAFE_SESSION = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MAX_DIR = 200;
type Checked<T> = T | null;

export function claudeProjectDir(cwd: string): string {
  const dir = cwd.replace(/[^A-Za-z0-9]/g, "-");
  if (dir.length <= MAX_DIR) return dir;
  let h = 0;
  for (let i = 0; i < cwd.length; i++) h = (Math.imul(h, 31) + cwd.charCodeAt(i)) | 0;
  return `${dir.slice(0, MAX_DIR)}-${Math.abs(h).toString(36)}`;
}

export const claudeSessionPath = (root: string, session: string, cwd: string): string | undefined =>
  SAFE_SESSION.test(session)
    ? `${root.replace(/\/+$/, "")}/projects/${claudeProjectDir(cwd)}/${session}.jsonl`
    : undefined;

function optional<T>(o: Rec, k: string, ok: (v: unknown) => v is T): Checked<T | undefined> {
  if (!Object.hasOwn(o, k)) return undefined;
  return ok(o[k]) ? o[k] : null;
}

const allValid = <T>(vs: readonly Checked<T>[]): vs is readonly T[] => vs.every((v) => v !== null);
const detail = (u: Rec, k: string) => (u[k] === null ? undefined : optional(u, k, isRec));

function decodeUsage(u: unknown): ClaudeUsage | undefined {
  if (!isRec(u) || !isCount(u["input_tokens"]) || !isCount(u["output_tokens"])) return undefined;
  const [ttl, details] = [detail(u, "cache_creation"), detail(u, "output_tokens_details")];
  if (ttl === null || details === null) return undefined;
  const counts = [
    optional(u, "cache_read_input_tokens", isCount),
    optional(u, "cache_creation_input_tokens", isCount),
    ttl && optional(ttl, "ephemeral_5m_input_tokens", isCount),
    ttl && optional(ttl, "ephemeral_1h_input_tokens", isCount),
    details && optional(details, "thinking_tokens", isCount),
  ];
  if (!allValid(counts)) return undefined;
  const [read, stated, w5m = 0, w1h, thought] = counts;
  const ttlSum = w5m + (w1h ?? 0);
  const writes = stated ?? (ttl ? ttlSum : undefined);
  const output = u["output_tokens"];
  if (!Number.isSafeInteger(ttlSum) || ttlSum > (writes ?? 0) || (thought ?? 0) > output)
    return undefined;
  const input = u["input_tokens"];
  return { input, output, cacheRead: read, cacheWrite: writes, cacheWrite1h: w1h, thought };
}

const SYNTHETIC = "<synthetic>";
const isZero = (u: ClaudeUsage | undefined) =>
  u !== undefined && Object.values(u).every((n) => (n ?? 0) === 0);

interface Line {
  readonly rec: Rec;
  readonly repeat: boolean;
}

function records(text: string): Line[] | undefined {
  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();
  const [out, seen]: [Line[], Set<string>] = [[], new Set()];
  for (const raw of lines) {
    const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    if (line.trim() === "") return undefined;
    let rec: unknown;
    try {
      rec = JSON.parse(line);
    } catch {
      return undefined;
    }
    if (!isRec(rec)) return undefined;
    out.push({ rec, repeat: seen.has(line) });
    seen.add(line);
  }
  return out;
}

interface Assistant {
  readonly primary: string | undefined;
  readonly uuid: string | undefined;
  readonly at: number;
  readonly model: string | undefined;
  readonly usage: ClaudeUsage | undefined;
  readonly history: boolean;
  readonly repeat: boolean;
}

const idText = (v: unknown): Checked<string | undefined> =>
  v === undefined ? undefined : typeof v !== "string" ? null : v.trim() ? v : undefined;

function assistant(rec: Rec, flags: Pick<Assistant, "history" | "repeat">): Assistant | undefined {
  const msg = rec["message"];
  const stamp = rec["timestamp"];
  const at = typeof stamp === "string" ? parseIsoUtc(stamp) : undefined;
  if (!isRec(msg) || at === undefined) return undefined;
  const [primary, uuid] = [idText(msg["id"]), idText(rec["uuid"])];
  const model = optional(msg, "model", (v): v is string => typeof v === "string" && !!v.trim());
  if (primary === null || uuid === null || model === null) return undefined;
  if (primary === undefined && uuid === undefined) return undefined;
  if (!Object.hasOwn(msg, "usage")) return { primary, uuid, at, model, usage: undefined, ...flags };
  const usage = decodeUsage(msg["usage"]);
  return usage && { primary, uuid, at, model, usage, ...flags };
}

function assistants(text: string, session: string, iv: ClaudeInterval): Assistant[] | undefined {
  const recs = records(text);
  if (recs === undefined) return undefined;
  const out: Assistant[] = [];
  for (const [i, { rec, repeat }] of recs.entries()) {
    if (Object.hasOwn(rec, "sessionId") && rec["sessionId"] !== session) return undefined;
    if (Object.hasOwn(rec, "cwd") && rec["cwd"] !== iv.cwd) return undefined;
    if (rec["type"] !== "assistant") continue;
    const a = assistant(rec, { history: i < iv.priorLines, repeat });
    if (a === undefined) return undefined;
    out.push(a);
  }
  return out;
}

function identities(rows: readonly Pick<Assistant, "primary" | "uuid">[]): string[] | undefined {
  const alias = new Map<string, string>();
  for (const { primary, uuid } of rows) {
    if (primary === undefined || uuid === undefined) continue;
    if ((alias.get(uuid) ?? primary) !== primary) return undefined;
    alias.set(uuid, primary);
  }
  const resolved = (a: Pick<Assistant, "primary" | "uuid">) => {
    const p = a.primary ?? (a.uuid === undefined ? undefined : alias.get(a.uuid));
    return p === undefined ? `u:${a.uuid ?? ""}` : `m:${p}`;
  };
  return rows.map(resolved);
}

export function claudeIntervalMessages(
  text: string,
  session: string,
  iv: ClaudeInterval,
): readonly ClaudeMessage[] | undefined {
  const rows = assistants(text, session, iv);
  const ids = rows && identities(rows);
  if (!rows || !ids) return undefined;
  const [models, suppressed, last, priced] = [
    new Map<string, string>(),
    new Set<string>(),
    new Map<string, ClaudeUsage>(),
    new Map<string, string>(),
  ];
  for (const [k, a] of rows.entries()) {
    const id = ids[k] ?? "";
    const known = models.get(id);
    if (a.model !== undefined && known !== undefined && known !== a.model) return undefined;
    if (a.model !== undefined) models.set(id, a.model);
    if (a.history || a.at < iv.afterMs) suppressed.add(id);
  }
  for (const [k, a] of rows.entries()) {
    const id = ids[k] ?? "";
    const synthetic = models.get(id) === SYNTHETIC;
    if (synthetic && !isZero(a.usage)) return undefined;
    if (synthetic || suppressed.has(id) || a.repeat || a.at > iv.throughMs) continue;
    if (a.model !== undefined) priced.set(id, a.model);
    if (a.usage !== undefined) last.set(id, a.usage);
  }
  const out = [...last].map(([id, usage]) => ({ model: priced.get(id), usage }));
  return out.length > 0 ? out : undefined;
}

type Role = ConversationItem["role"];
interface Visible {
  readonly line: number;
  readonly role: Role;
  readonly primary: string | undefined;
  readonly uuid: string | undefined;
  readonly indexed: boolean;
  readonly blocks: readonly (readonly [number, string])[];
}
const HIDDEN = ["isSidechain", "isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"];

function textBlocks(content: unknown, first: number): Checked<(readonly [number, string])[]> {
  if (typeof content === "string") return content ? [[first, content]] : [];
  if (!Array.isArray(content)) return null;
  const out: (readonly [number, string])[] = [];
  for (const [j, b] of content.entries()) {
    if (!isRec(b) || b["type"] !== "text") continue;
    if (typeof b["text"] !== "string") return null;
    if (b["text"]) out.push([first + j, b["text"]]);
  }
  return out;
}

function visible(rec: Rec, line: number): Checked<Visible | undefined> {
  const [role, msg] = [rec["type"], rec["message"]];
  if (role !== "user" && role !== "assistant") return undefined;
  if (!isRec(msg) || msg["role"] !== role) return null;
  const [primary, uuid] = [
    role === "assistant" ? idText(msg["id"]) : undefined,
    idText(rec["uuid"]),
  ];
  const index = optional(rec, "apiBlockIndex", isCount);
  if (primary === null || uuid === null || index === null) return null;
  if (HIDDEN.some((k) => rec[k] === true) || msg["model"] === SYNTHETIC) return undefined;
  const blocks = textBlocks(msg["content"], index ?? 0);
  if (blocks === null || (blocks.length > 0 && uuid === undefined && primary === undefined))
    return null;
  return { line, role, primary, uuid, indexed: index !== undefined, blocks };
}

function visibleRows(text: string, session: string, cwd: string): Visible[] | undefined {
  const recs = records(text);
  if (recs === undefined) return undefined;
  const out: Visible[] = [];
  for (const [line, { rec, repeat }] of recs.entries()) {
    if (Object.hasOwn(rec, "sessionId") && rec["sessionId"] !== session) return undefined;
    if (Object.hasOwn(rec, "cwd") && rec["cwd"] !== cwd) return undefined;
    const row = visible(rec, line);
    if (row === null) return undefined;
    if (row && !repeat) out.push(row);
  }
  return out;
}

export function claudeConversationItems(
  text: string,
  session: string,
  cwd: string,
): readonly ConversationItem[] | undefined {
  const rows = visibleRows(text, session, cwd);
  const ids = rows && identities(rows.filter((r) => r.role === "assistant"));
  if (!rows || !ids) return undefined;
  const [items, owner] = [new Map<string, ConversationItem>(), new Map<string, string>()];
  let a = 0;
  for (const r of rows) {
    const native = r.role === "assistant" ? ids[a++] : `u:${r.uuid ?? ""}`;
    for (const [slot, body] of r.blocks) {
      const id = `${r.role}:${native ?? ""}:${slot}`;
      const was = items.get(id);
      if (was && owner.get(id) !== (r.uuid ?? "") && !r.indexed) return undefined;
      if (was?.text === body) continue;
      const order = was?.order ?? items.size;
      items.set(id, { id, order, revision: r.line, role: r.role, text: body });
      owner.set(id, r.uuid ?? "");
    }
  }
  return [...items.values()];
}
