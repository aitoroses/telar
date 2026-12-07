import { answer, contract, defineClass, defineInstallation, defineQuery, defineRunner, defineSource, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { caseStory, cases, claudeCodeRunner } from "telar/std";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const empty = contract("empty", {});
const work = protocol("work", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(w, empty)] })] });
const gate = protocol("gate", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [step("start", { from: "open", to: "mid", needs: [answer(w, empty)] }), step("stop", { from: "mid", to: "done", needs: [answer(w, empty)], optional: true })] });
const idle = protocol("idle", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "done"], start: "open", final: ["done"], steps: [step("stop", { from: "open", to: "done", needs: [answer(w, empty)], optional: true })] });
interface Opts { readonly model?: string; readonly bin?: string; }
const schema: StandardSchema<Opts> = { "~standard": { version: 1, vendor: "acme", validate(raw) {
  if (raw === undefined) return { value: {} };
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return { issues: [{ message: "must be object" }] };
  const out: { model?: string; bin?: string } = {};
  for (const [k, v] of Object.entries(raw)) {
    if (k !== "model" && k !== "bin") return { issues: [{ path: [k], message: `unknown ${k}` }] };
    if (typeof v !== "string" || !v) return { issues: [{ path: [k], message: `empty ${k}` }] };
    out[k] = v;
  }
  return { value: out };
} } };
const fake = defineRunner({ id: "acme/runner/fake/1", options: schema,
  wake({ seat, prompt, ref, options }, p) {
    const args = ref ? ["wake-resume", ref, JSON.stringify(seat.binding)] : ["wake-new", seat.seat, JSON.stringify(seat.binding)];
    const out = p.process({ executable: options.bin ?? "fake-agent", args, stdin: prompt, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } });
    const j = JSON.parse(out.stdout);
    return { ref: j.ref, state: j.state, holder: { runner: "fake", ...(options.model ? { model: options.model } : {}), thread: j.ref } };
  },
  poll({ ref, options }, p) { return JSON.parse(p.process({ executable: options.bin ?? "fake-agent", args: ["poll", ref] }).stdout); },
  end({ seat, ref, options }, p) { if (p.process({ executable: options.bin ?? "fake-agent", args: ["end", ref, seat.seat] }).exitCode !== 0) throw new Error(`end ${ref} failed`); },
});
const rows: StandardSchema<Record<string, unknown>> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => ({ value: raw as Record<string, unknown> }) } };
const seatDims = defineQuery({ name: "seat-dims", row: rows, sql: "SELECT seat_id AS seat, model, account, runtime FROM (SELECT json_extract(payload, '$.seat_id') AS seat_id, json_extract(payload, '$.holder.model') AS model, json_extract(payload, '$.holder.account') AS account, json_extract(payload, '$.holder.runtime') AS runtime, ROW_NUMBER() OVER (PARTITION BY json_extract(payload, '$.seat_id') ORDER BY seq DESC) AS rn FROM facts WHERE kind = 'seat-bound') WHERE rn = 1" });
const text: StandardSchema<string> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => typeof raw === "string" ? { value: raw } : { issues: [{ message: "must be a string" }] } } };
const more = defineSource({ id: "acme/source/more/1", options: rows, event: { title: text },
  poll: (_input, p) => JSON.parse(p.process({ executable: "fake-agent", args: ["events", "-"] }).stdout) });
export const acme = defineInstallation({ name: "acme", capabilities: ["process"], runners: [fake, claudeCodeRunner], sources: [more], queries: [cases, caseStory, seatDims],
  spec: ({ name, grants, bindings }: { readonly name: string; readonly grants?: Record<string, unknown>; readonly bindings?: Record<string, unknown> }) => installation({
    name, roles: [w], classes: [ops], root: work, protocols: [work, gate, idle],
    roster: { seating: {}, caps: {}, grants: (grants ?? { acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] }, "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } }) as never, ...(bindings ? { bindings: bindings as never } : {}) },
  }) });
export const { declare, call } = acme;
