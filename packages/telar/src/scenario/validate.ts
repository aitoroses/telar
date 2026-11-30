import {
  ScenarioCompileError,
  type ScenarioIssue,
  type ScenarioStepV1,
  type TelarScenarioV1,
} from "./types.js";

type Rec = Readonly<Record<string, unknown>>;
type AliasKind = "case" | "seat" | "message";

export const SCENARIO_ID_RE: RegExp = /^[a-z0-9][a-z0-9/_.-]*$/;
export const STEP_ID_RE: RegExp = /^[a-z0-9][a-z0-9/_.-]*$/;
export const NAMESPACED_RE: RegExp = /^[a-z][a-z0-9-]*\.[a-z][a-z0-9-]*$/;
export const LABEL_RE: RegExp = /^[a-z][a-z0-9-]*$/;
export const STEP_NOTE_RE: RegExp = /^\[id:([a-z0-9][a-z0-9/_.-]*)\](?: ([\s\S]*))?$/;

const ISO_UTC_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?Z$/;

function daysInMonth(year: number, month: number): number {
  if (month === 2) {
    const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
    return leap ? 29 : 28;
  }
  if (month === 4 || month === 6 || month === 9 || month === 11) {
    return 30;
  }
  return 31;
}

export function isIsoUtcTimestamp(value: string): boolean {
  const match = ISO_UTC_RE.exec(value);
  if (match === null) return false;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const hour = Number(match[4]);
  const minute = Number(match[5]);
  const second = Number(match[6]);
  if (month < 1 || month > 12 || day < 1 || day > 31) return false;
  if (hour > 23 || minute > 59 || second > 59) return false;
  return day <= daysInMonth(year, month);
}

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isSafeNonNegInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function joinPath(base: string, seg: string): string {
  return base.length > 0 ? `${base}.${seg}` : seg;
}

function recEntries(value: unknown): readonly [string, unknown][] {
  return isRec(value) ? Object.entries(value) : [];
}

function eachItem(value: unknown, fn: (item: unknown, idx: number) => void): void {
  if (Array.isArray(value)) {
    value.forEach(fn);
  }
}

export function stepIdOf(step: Pick<ScenarioStepV1, "note">): string | undefined {
  if (typeof step.note !== "string") return undefined;
  const match = STEP_NOTE_RE.exec(step.note);
  return match?.[1];
}

export function stepById<S extends Pick<ScenarioStepV1, "note">>(
  sc: { readonly steps: readonly S[] },
  id: string,
): S {
  if (!STEP_ID_RE.test(id)) {
    throw new ScenarioCompileError("stepById", `invalid step id ${JSON.stringify(id)}`);
  }
  const found = sc.steps.find((s) => stepIdOf(s) === id);
  if (found === undefined) {
    throw new ScenarioCompileError(
      "stepById",
      `scenario has no step with id ${JSON.stringify(id)}`,
    );
  }
  return found;
}

function checkEmbedded(
  val: unknown,
  aliases: ReadonlyMap<string, AliasKind>,
  at: string,
  out: ScenarioIssue[],
): void {
  if (typeof val === "string") {
    if (val.startsWith("$") && !aliases.has(val.slice(1))) {
      out.push({ path: at, message: `unbound alias ${JSON.stringify(val)}` });
    }
    return;
  }
  if (Array.isArray(val)) {
    val.forEach((el, idx) => {
      checkEmbedded(el, aliases, `${at}[${String(idx)}]`, out);
    });
    return;
  }
  if (isRec(val)) {
    for (const [k, v] of Object.entries(val)) {
      if (k === "$absent" || k === "$contains") continue;
      checkEmbedded(v, aliases, joinPath(at, k), out);
    }
  }
}

function hasParentCycle(
  start: string,
  first: string,
  parents: ReadonlyMap<string, string>,
): boolean {
  let cur: string | undefined = first;
  const seen = new Set<string>();
  while (cur !== undefined && !seen.has(cur)) {
    seen.add(cur);
    if (cur === start) return true;
    cur = parents.get(cur);
  }
  return false;
}

function validateLabels(labels: unknown, path: string, out: ScenarioIssue[]): void {
  if (labels === undefined) return;
  if (!isRec(labels)) {
    out.push({ path, message: "seat labels must be an object" });
    return;
  }
  for (const [k, v] of Object.entries(labels)) {
    if (!LABEL_RE.test(k)) {
      out.push({ path: joinPath(path, k), message: `invalid seat label key ${JSON.stringify(k)}` });
    }
    if (typeof v !== "string" || !LABEL_RE.test(v)) {
      out.push({
        path: joinPath(path, k),
        message: `invalid seat label value ${JSON.stringify(v)}`,
      });
    }
  }
}

function validateExtensionsKeys(ext: unknown, path: string, out: ScenarioIssue[]): void {
  if (ext === undefined) return;
  if (!isRec(ext)) {
    out.push({ path, message: "extensions must be an object" });
    return;
  }
  for (const key of Object.keys(ext)) {
    if (!NAMESPACED_RE.test(key)) {
      out.push({
        path: joinPath(path, key),
        message: `extension key must be '<namespace>.<name>', got ${JSON.stringify(key)}`,
      });
    }
  }
}

function validateMatchBox(
  box: unknown,
  aliases: ReadonlyMap<string, AliasKind>,
  base: string,
  out: ScenarioIssue[],
): void {
  if (!isRec(box)) return;
  for (const key of ["contains", "sequence", "absent"] as const) {
    eachItem(box[key], (item, idx) => {
      checkEmbedded(item, aliases, `${base}.${key}[${String(idx)}]`, out);
    });
  }
  eachItem(box["counts"], (item, idx) => {
    if (!isRec(item)) return;
    const cpath = `${base}.counts[${String(idx)}]`;
    if (!isSafeNonNegInt(item["equals"])) {
      out.push({ path: `${cpath}.equals`, message: "count equals must be a non-negative integer" });
    }
    checkEmbedded(item["match"], aliases, `${cpath}.match`, out);
  });
}

function validateHeader(raw: Rec, out: ScenarioIssue[]): void {
  if (raw["format"] !== "telar.scenario/1") {
    out.push({ path: "format", message: 'format must be "telar.scenario/1"' });
  }
  if (typeof raw["id"] !== "string" || !SCENARIO_ID_RE.test(raw["id"])) {
    out.push({ path: "id", message: `invalid scenario id ${JSON.stringify(raw["id"])}` });
  }
  if (typeof raw["title"] !== "string" || raw["title"].length === 0) {
    out.push({ path: "title", message: "title must be a non-empty string" });
  }
  if (raw["stories"] !== undefined) {
    if (!Array.isArray(raw["stories"])) {
      out.push({ path: "stories", message: "stories must be an array" });
    } else {
      const seen = new Set<string>();
      raw["stories"].forEach((s: unknown, idx) => {
        if (typeof s !== "string" || s.length === 0) {
          out.push({ path: `stories[${String(idx)}]`, message: "story id must be non-empty" });
        } else if (seen.has(s)) {
          out.push({
            path: `stories[${String(idx)}]`,
            message: `duplicate story id ${JSON.stringify(s)}`,
          });
        } else {
          seen.add(s);
        }
      });
    }
  }
  const spec = raw["spec"];
  if (typeof spec === "string") {
    if (spec.length === 0) out.push({ path: "spec", message: "spec path must be non-empty" });
  } else if (!isRec(spec) || spec["format"] !== "telar.spec/1") {
    out.push({ path: "spec", message: "spec must be a path or a compiled telar.spec/1 object" });
  }
  const world = raw["world"];
  if (world !== undefined) {
    if (!isRec(world)) {
      out.push({ path: "world", message: "world must be an object" });
    } else {
      if (
        world["clockStart"] !== undefined &&
        (typeof world["clockStart"] !== "string" || !isIsoUtcTimestamp(world["clockStart"]))
      ) {
        out.push({
          path: "world.clockStart",
          message: "clockStart must be a UTC ISO-8601 timestamp",
        });
      }
      validateExtensionsKeys(world["extensions"], "world.extensions", out);
    }
  }
}

export function validateScenario(raw: TelarScenarioV1): void {
  const out: ScenarioIssue[] = [];
  if (!isRec(raw)) {
    throw new ScenarioCompileError("scenario", "scenario must be an object");
  }
  validateHeader(raw, out);
  const steps = raw["steps"];
  if (!Array.isArray(steps) || steps.length === 0) {
    out.push({ path: "steps", message: "scenario must declare at least one step" });
  }

  const aliases = new Map<string, AliasKind>();
  const seenStepIds = new Set<string>();

  const bind = (name: unknown, kind: AliasKind, path: string): void => {
    if (typeof name !== "string") return;
    if (name.length === 0 || name.startsWith("$") || aliases.has(name)) {
      out.push({ path, message: `bad or duplicate alias ${JSON.stringify(name)}` });
    } else {
      aliases.set(name, kind);
    }
  };

  const ref = (value: unknown, kind: AliasKind, path: string): void => {
    if (
      typeof value === "string" &&
      (!value.startsWith("$") || aliases.get(value.slice(1)) !== kind)
    ) {
      out.push({ path, message: `unbound ${kind} alias ${JSON.stringify(value)}` });
    }
  };

  if (Array.isArray(steps)) {
    steps.forEach((step: unknown, idx) => {
      const sp = `steps[${String(idx)}]`;
      if (!isRec(step)) {
        out.push({ path: sp, message: "step must be an object" });
        return;
      }
      if (typeof step["note"] === "string") {
        const sid = stepIdOf({ note: step["note"] });
        if (sid !== undefined) {
          if (seenStepIds.has(sid)) {
            out.push({ path: `${sp}.note`, message: `duplicate step id ${JSON.stringify(sid)}` });
          } else {
            seenStepIds.add(sid);
          }
        }
      }
      const inp = isRec(step["input"]) ? step["input"] : undefined;
      if (inp === undefined || typeof inp["kind"] !== "string") {
        out.push({ path: `${sp}.input`, message: "step input must be an object with a kind" });
      } else {
        const ip = `${sp}.input`;
        const kind = inp["kind"];
        if (kind === "open") {
          ref(inp["parent"], "case", `${ip}.parent`);
          bind(inp["as"], "case", `${ip}.as`);
        } else if (kind === "bind-seat") {
          ref(inp["case"], "case", `${ip}.case`);
          validateLabels(inp["labels"], `${ip}.labels`, out);
          bind(inp["as"], "seat", `${ip}.as`);
        } else if (kind === "close-seat") {
          ref(inp["seat"], "seat", `${ip}.seat`);
        } else if (kind === "cancel") {
          ref(inp["case"], "case", `${ip}.case`);
        } else if (kind === "read") {
          ref(inp["seat"], "seat", `${ip}.seat`);
          ref(inp["message"], "message", `${ip}.message`);
        } else if (kind === "answer" || kind === "message") {
          ref(inp["case"], "case", `${ip}.case`);
          ref(inp["seat"], "seat", `${ip}.seat`);
          if (kind === "answer" && inp["message"] !== undefined) {
            ref(inp["message"], "message", `${ip}.message`);
          }
        } else if (kind === "clock") {
          const hasAt = inp["at"] !== undefined;
          const hasAdvance = inp["advanceMs"] !== undefined;
          if (hasAt === hasAdvance) {
            out.push({ path: ip, message: "clock input requires exactly one of at or advanceMs" });
          } else if (hasAt) {
            if (typeof inp["at"] !== "string" || !isIsoUtcTimestamp(inp["at"])) {
              out.push({ path: `${ip}.at`, message: "clock.at must be a UTC ISO-8601 timestamp" });
            }
          } else if (!isSafeNonNegInt(inp["advanceMs"])) {
            out.push({
              path: `${ip}.advanceMs`,
              message: "clock.advanceMs must be a non-negative safe integer",
            });
          }
        } else if (
          kind !== "role-availability" &&
          kind !== "world-event" &&
          kind !== "adopt" &&
          !NAMESPACED_RE.test(kind)
        ) {
          out.push({
            path: `${ip}.kind`,
            message: `unknown input kind ${JSON.stringify(kind)} (namespaced inputs must match '<ns>.<name>')`,
          });
        }
      }

      const bEntries = recEntries(step["bind"]).filter((e): e is [string, Rec] => isRec(e[1]));
      if (bEntries.length > 0) {
        const bp = `${sp}.bind`;
        const parents = new Map<string, string>();
        for (const [a, desc] of bEntries) {
          const dkind = desc["kind"];
          if (dkind === "case" || dkind === "seat" || dkind === "message") {
            bind(a, dkind, `${bp}.${a}`);
          } else {
            out.push({
              path: `${bp}.${a}.kind`,
              message: `invalid bind kind ${JSON.stringify(dkind)}`,
            });
          }
        }
        for (const [a, desc] of bEntries) {
          if (desc["kind"] === "case") {
            ref(desc["parent"], "case", `${bp}.${a}.parent`);
            if (typeof desc["parent"] === "string" && desc["parent"].startsWith("$")) {
              parents.set(a, desc["parent"].slice(1));
            }
          } else if (desc["kind"] === "seat" || desc["kind"] === "message") {
            ref(desc["case"], "case", `${bp}.${a}.case`);
          }
        }
        for (const [a, p] of parents) {
          if (p === a || hasParentCycle(a, p, parents)) {
            out.push({ path: `${bp}.${a}.parent`, message: `cyclic parent reference for ${a}` });
          }
        }
      }

      if (!isRec(step["expect"])) return;
      const ex = step["expect"];
      const ep = `${sp}.expect`;
      const checkDebt = (d: unknown, at: string): void => {
        if (isRec(d) && d["message"] !== undefined) {
          ref(d["message"], "message", `${at}.message`);
        }
      };
      for (const field of ["states", "phases", "data", "debts"] as const) {
        for (const [k, v] of recEntries(ex[field])) {
          ref(k, "case", `${ep}.${field}.${k}`);
          if (field === "data") checkEmbedded(v, aliases, `${ep}.data.${k}`, out);
          if (field === "debts") {
            for (const [roleName, dv] of recEntries(v)) {
              if (Array.isArray(dv)) {
                dv.forEach((it, j) => {
                  checkDebt(it, `${ep}.debts.${k}.${roleName}[${String(j)}]`);
                });
              } else {
                checkDebt(dv, `${ep}.debts.${k}.${roleName}`);
              }
            }
          }
        }
      }
      for (const [s, items] of recEntries(ex["seatDebts"])) {
        ref(s, "seat", `${ep}.seatDebts.${s}`);
        eachItem(items, (it, j) => {
          if (isRec(it)) ref(it["case"], "case", `${ep}.seatDebts.${s}[${String(j)}].case`);
        });
      }
      for (const [s, v] of recEntries(ex["views"])) {
        ref(s, "seat", `${ep}.views.${s}`);
        if (!isRec(v)) continue;
        eachItem(v["visibleCases"], (c, j) => {
          ref(c, "case", `${ep}.views.${s}.visibleCases[${String(j)}]`);
        });
        eachItem(v["hiddenCases"], (c, j) => {
          ref(c, "case", `${ep}.views.${s}.hiddenCases[${String(j)}]`);
        });
        for (const [c, cd] of recEntries(v["caseData"])) {
          ref(c, "case", `${ep}.views.${s}.caseData.${c}`);
          checkEmbedded(cd, aliases, `${ep}.views.${s}.caseData.${c}`, out);
        }
      }
      validateMatchBox(ex["trail"], aliases, `${ep}.trail`, out);
      if (isRec(ex["world"])) {
        eachItem(ex["world"]["awaitedChecks"], (c, j) => {
          if (isRec(c)) {
            checkEmbedded(c["args"], aliases, `${ep}.world.awaitedChecks[${String(j)}].args`, out);
          }
        });
        validateMatchBox(ex["world"]["calls"], aliases, `${ep}.world.calls`, out);
      }
      validateExtensionsKeys(ex["extensions"], `${ep}.extensions`, out);
    });
  }

  const [first, ...rest] = out;
  if (first !== undefined) {
    throw new ScenarioCompileError(first.path, first.message, [first, ...rest]);
  }
}
