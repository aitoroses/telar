import { t, type AnnotationsInput, type Brand, type TypeDef } from "../spec.js";

export const ISO_UTC_VALIDATOR_ID = "telar.std/iso-utc/1" as const;

export type IsoUtcTimestamp = Brand<string, "IsoUtcTimestamp">;

export function isoUtcTimestamp(opts?: AnnotationsInput): TypeDef<IsoUtcTimestamp> {
  return t.string({
    nonEmpty: true,
    brand: "IsoUtcTimestamp",
    validator: ISO_UTC_VALIDATOR_ID,
    audience: opts?.audience ?? "agent",
    description:
      opts?.description ?? "UTC ISO-8601 timestamp ending in Z (for example 2026-12-02T14:00:00Z)",
    examples: opts?.examples ?? ["2026-12-02T14:00:00Z"],
    ...(opts?.guide !== undefined ? { guide: opts.guide } : {}),
  });
}
