const ISO_UTC_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{3}))?Z$/;
const CANONICAL_ISO_UTC_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;
const DAY_MS = 86_400_000;

function daysFromCivil(year: number, month: number, day: number): number {
  const y = month <= 2 ? year - 1 : year;
  const era = Math.floor(y / 400);
  const yoe = y - era * 400;
  const doy = Math.floor((153 * (month + (month > 2 ? -3 : 9)) + 2) / 5) + day - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146_097 + doe - 719_468;
}

function civilFromDays(days: number): readonly [number, number, number] {
  const z = days + 719_468;
  const era = Math.floor(z / 146_097);
  const doe = z - era * 146_097;
  const yoe = Math.floor(
    (doe - Math.floor(doe / 1460) + Math.floor(doe / 36_524) - Math.floor(doe / 146_096)) / 365,
  );
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const day = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const month = mp < 10 ? mp + 3 : mp - 9;
  return [yoe + era * 400 + (month <= 2 ? 1 : 0), month, day];
}

/** Milliseconds since the epoch of an ISO-UTC instant, or undefined. Pure: telar's QuickJS has no `Date`. */
export function parseIsoUtc(value: string): number | undefined {
  const m = ISO_UTC_RE.exec(value);
  if (m === null) return undefined;
  const [year, month, day, hour, minute, second] = m.slice(1, 7).map(Number);
  const ms = Number(m[7] ?? "0");
  if (
    year === undefined ||
    month === undefined ||
    day === undefined ||
    hour === undefined ||
    minute === undefined ||
    second === undefined ||
    month < 1 ||
    month > 12 ||
    day < 1 ||
    hour > 23 ||
    minute > 59 ||
    second > 59
  ) {
    return undefined;
  }
  const days = daysFromCivil(year, month, day);
  if (civilFromDays(days)[2] !== day) return undefined;
  return days * DAY_MS + ((hour * 60 + minute) * 60 + second) * 1000 + ms;
}

function pad(n: number, width = 2): string {
  return String(n).padStart(width, "0");
}

/** True iff `value` is the single canonical UTC form (`YYYY-MM-DDTHH:MM:SS.sssZ`) and a real instant. */
export function isCanonicalIsoUtc(value: string): boolean {
  return CANONICAL_ISO_UTC_RE.test(value) && parseIsoUtc(value) !== undefined;
}

export function formatIsoUtc(ms: number): string {
  const days = Math.floor(ms / DAY_MS);
  const [year, month, day] = civilFromDays(days);
  const rest = ms - days * DAY_MS;
  const time = `${pad(Math.floor(rest / 3_600_000))}:${pad(Math.floor(rest / 60_000) % 60)}:${pad(Math.floor(rest / 1000) % 60)}.${pad(rest % 1000, 3)}`;
  return `${pad(year, 4)}-${pad(month)}-${pad(day)}T${time}Z`;
}

/**
 * The UTC offset of an IANA zone at an instant, in minutes, or undefined for an unknown zone.
 * telar's host answers it from the tzdb bundled with the telar release.
 */
export function zoneOffset(zone: string, epochMs: number): number | undefined {
  const host: unknown = Reflect.get(globalThis, "__telar_zone_offset");
  if (typeof host !== "function") return undefined;
  const minutes: unknown = Reflect.apply(host, undefined, [zone, Math.trunc(epochMs)]);
  return typeof minutes === "number" && Number.isFinite(minutes) ? minutes : undefined;
}
