export function stableEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") {
    return false;
  }
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!stableEqual(a[i], b[i])) return false;
    }
    return true;
  }
  if (Array.isArray(b)) return false;
  let aCount = 0;
  for (const key in a) {
    if (!Object.prototype.hasOwnProperty.call(a, key)) continue;
    const av: unknown = Reflect.get(a, key);
    if (av === undefined) continue;
    aCount++;
    if (!Object.prototype.hasOwnProperty.call(b, key)) return false;
    if (!stableEqual(av, Reflect.get(b, key))) return false;
  }
  let bCount = 0;
  for (const key in b) {
    if (!Object.prototype.hasOwnProperty.call(b, key)) continue;
    if (Reflect.get(b, key) !== undefined) bCount++;
  }
  return aCount === bCount;
}
