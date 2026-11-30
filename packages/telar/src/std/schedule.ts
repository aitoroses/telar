import { formatIsoUtc, parseIsoUtc, zoneOffset } from "../iso.js";
import type { StandardSchema, StandardSchemaIssue } from "../standard-schema.js";
import { defineSource, type Source } from "../source.js";

export type ScheduleDay = "sun" | "mon" | "tue" | "wed" | "thu" | "fri" | "sat";

/** Poll cadence (`every`), or a ritual on the calendar of an IANA zone (`at`, `tz`, `on`). */
export type ScheduleOptions =
  | { readonly every: string }
  | { readonly at: string; readonly tz: string; readonly on?: readonly ScheduleDay[] };

export const SCHEDULE_SOURCE_ID = "telar.std/source/schedule/1";

const DAYS: readonly ScheduleDay[] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const MINUTE_MS = 60_000;
const DAY_MS = 86_400_000;
const EVERY_RE = /^([1-9][0-9]*)(m|h)$/;
const AT_RE = /^([01][0-9]|2[0-3]):([0-5][0-9])$/;

type Parsed =
  | { readonly kind: "every"; readonly ms: number; readonly options: ScheduleOptions }
  | {
      readonly kind: "at";
      readonly minute: number;
      readonly tz: string;
      readonly on: ReadonlySet<number>;
      readonly options: ScheduleOptions;
    };

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function issue(path: string, message: string): readonly StandardSchemaIssue[] {
  return [{ path: path.length > 0 ? [path] : [], message }];
}

function parseEvery(raw: unknown): Parsed | readonly StandardSchemaIssue[] {
  const m = typeof raw === "string" ? EVERY_RE.exec(raw) : null;
  if (m === null)
    return issue("every", 'every must be "<n>m" or "<n>h"; use at and tz for a ritual');
  const ms = Number(m[1]) * (m[2] === "h" ? 60 : 1) * MINUTE_MS;
  return { kind: "every", ms, options: { every: m[0] } };
}

function parseOn(raw: unknown): readonly ScheduleDay[] | undefined {
  if (raw === undefined) return DAYS;
  if (!Array.isArray(raw) || raw.length === 0) return undefined;
  const days = raw.map((d: unknown) => DAYS.find((name) => name === d));
  return days.every((d) => d !== undefined) ? days : undefined;
}

function parseAt(raw: Readonly<Record<string, unknown>>): Parsed | readonly StandardSchemaIssue[] {
  const m = typeof raw["at"] === "string" ? AT_RE.exec(raw["at"]) : null;
  if (m === null) return issue("at", 'at must be "HH:MM"');
  const tz = raw["tz"];
  if (typeof tz !== "string" || zoneOffset(tz, 0) === undefined) {
    return issue("tz", "tz must be an IANA time zone, such as Europe/Madrid");
  }
  const on = parseOn(raw["on"]);
  if (on === undefined) return issue("on", `on must be a non-empty list of ${DAYS.join(", ")}`);
  const days = new Set(on.map((d) => DAYS.indexOf(d)));
  const options = { at: m[0], tz, ...(raw["on"] === undefined ? {} : { on }) };
  return { kind: "at", minute: Number(m[1]) * 60 + Number(m[2]), tz, on: days, options };
}

function parseOptions(raw: unknown): Parsed | readonly StandardSchemaIssue[] {
  if (!isRec(raw)) return issue("", "options must be an object");
  const allowed = "every" in raw ? ["every"] : ["at", "tz", "on"];
  const extra = Object.keys(raw).find((k) => !allowed.includes(k));
  if (extra !== undefined) return issue(extra, `${extra} is not an option of this form`);
  return "every" in raw ? parseEvery(raw["every"]) : parseAt(raw);
}

const optionsSchema: StandardSchema<ScheduleOptions> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (raw) => {
      const parsed = parseOptions(raw);
      return "kind" in parsed ? { value: parsed.options } : { issues: parsed };
    },
  },
};

const slotSchema: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (raw) =>
      typeof raw === "string" && parseIsoUtc(raw) !== undefined
        ? { value: raw }
        : { issues: [{ message: "slot must be an ISO-UTC instant" }] },
  },
};

function offsetMs(tz: string, epochMs: number): number {
  return (zoneOffset(tz, epochMs) ?? 0) * MINUTE_MS;
}

/** The instant of a wall time in `tz`, with the "compatible" disambiguation of Temporal and RFC 5545. */
function wallToInstant(wallMs: number, tz: string): number {
  const before = wallMs - offsetMs(tz, wallMs - DAY_MS);
  const after = wallMs - offsetMs(tz, wallMs + DAY_MS);
  const fits = (t: number): boolean => t + offsetMs(tz, t) === wallMs;
  if (fits(before) && fits(after)) return Math.min(before, after);
  if (fits(before)) return before;
  if (fits(after)) return after;
  return before;
}

function latestCalendarSlot(
  nowMs: number,
  at: Extract<Parsed, { kind: "at" }>,
): number | undefined {
  const today = Math.floor((nowMs + offsetMs(at.tz, nowMs)) / DAY_MS);
  for (let day = today; day >= today - 7; day -= 1) {
    if (!at.on.has((((day + 4) % 7) + 7) % 7)) continue;
    const slot = wallToInstant(day * DAY_MS + at.minute * MINUTE_MS, at.tz);
    if (slot <= nowMs) return slot;
  }
  return undefined;
}

/**
 * std's schedule, written on the public SDK like any installation's source.
 * Missed slots collapse to the latest one, and each slot's key is its ISO-UTC instant.
 */
export const schedule: Source<
  typeof SCHEDULE_SOURCE_ID,
  ScheduleOptions,
  { readonly slot: StandardSchema<string> }
> = defineSource({
  id: SCHEDULE_SOURCE_ID,
  options: optionsSchema,
  event: { slot: slotSchema },
  poll: ({ now, last, options }) => {
    const parsed = parseOptions(options);
    const nowMs = parseIsoUtc(now);
    if (!("kind" in parsed) || nowMs === undefined) return [];
    const slotMs =
      parsed.kind === "every"
        ? Math.floor(nowMs / parsed.ms) * parsed.ms
        : latestCalendarSlot(nowMs, parsed);
    const lastMs = last === undefined ? undefined : parseIsoUtc(last.at);
    if (slotMs === undefined || (lastMs !== undefined && slotMs <= lastMs)) return [];
    const slot = formatIsoUtc(slotMs);
    return [{ key: slot, at: slot, data: { slot } }];
  },
});
