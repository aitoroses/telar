import { ack, answer, check, contract, defineClass, defineInstallation, defineRunner, emit, fields, guide, installation, message, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const c = role("chief", { view: "all" });
const u = role("user", { view: "all" });
const ops = defineClass("ops", { authorized: [w, c, u] });
const empty = contract("empty", {});
const gate = check("gate.done", { input: empty });
const ping = message("ping", { payload: empty, template: () => guide`ping`, ack: ack.none() });
const work = protocol("work", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "waiting", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("submit", { from: "open", to: "waiting", needs: [answer(w, empty)] }),
    step("finish", { from: "waiting", to: "done", needs: [gate({})] }),
  ],
});
const desk = protocol("desk", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("close", { from: "open", to: "done", needs: [answer(c, empty)], optional: true })],
});
const closemsg = protocol("closemsg", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("notify", { from: "open", to: "done", needs: [answer(c, empty)], then: [emit(ping, { to: w, payload: {} })] })],
});
const openmsg = protocol("openmsg", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "notified", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("notify", { from: "open", to: "notified", needs: [answer(c, empty)], then: [emit(ping, { to: w, payload: {} })] }),
    step("finish", { from: "notified", to: "done", optional: true, needs: [answer(c, empty)] }),
  ],
});
const twostep = protocol("twostep", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["one", "two", "done"],
  start: "one",
  final: ["done"],
  steps: [
    step("first", { from: "one", to: "two", needs: [answer(w, empty)] }),
    step("second", { from: "two", to: "done", needs: [answer(w, empty)] }),
  ],
});
const schema: StandardSchema<Record<string, never>> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const fake = defineRunner({
  id: "acme/runner/fake/1",
  options: schema,
  wake({ seat, prompt, ref }, p) {
    const args = ref ? ["wake-resume", ref, seat.role] : ["wake-new", seat.seat, seat.role];
    const out = p.process({ executable: "fake-agent", args, stdin: prompt });
    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || "wake failed");
    const j = JSON.parse(out.stdout);
    return { ref: j.ref, state: j.state, ...(j.lastReply ? { lastReply: j.lastReply } : {}), holder: { runner: "fake", thread: j.ref } };
  },
  poll({ ref }, p) {
    const out = p.process({ executable: "fake-agent", args: ["poll", ref] });
    return JSON.parse(out.stdout);
  },
  end({ ref }, p) { p.process({ executable: "fake-agent", args: ["end", ref] }); },
});
export const acme = defineInstallation({
  name: "acme",
  capabilities: ["process"],
  runners: [fake],
  spec: ({ name }) => installation({
    name,
    roles: [w, c, u],
    classes: [ops],
    root: work,
    protocols: [work, desk, closemsg, openmsg, twostep],
    checks: [gate],
    messages: [ping],
    roster: { seating: {}, caps: {}, bindings: { worker: { by: "all" }, chief: { by: "all" }, user: { by: "all" } }, grants: { acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] } } },
  }),
});
export const { declare, call } = acme;
