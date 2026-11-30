function zoneOffset(zone: string, epochMs: number): number | undefined {
  let format: Intl.DateTimeFormat;
  try {
    format = new Intl.DateTimeFormat("en-US", {
      timeZone: zone,
      hourCycle: "h23",
      year: "numeric",
      month: "numeric",
      day: "numeric",
      hour: "numeric",
      minute: "numeric",
      second: "numeric",
    });
  } catch {
    return undefined;
  }
  const part = (type: string): number =>
    Number(format.formatToParts(epochMs).find((p) => p.type === type)?.value ?? "0");
  const wall = Date.UTC(
    part("year"),
    part("month") - 1,
    part("day"),
    part("hour"),
    part("minute"),
    part("second"),
  );
  return Math.round((wall - (epochMs - (epochMs % 1000))) / 60_000);
}

Reflect.set(globalThis, "__telar_zone_offset", zoneOffset);
