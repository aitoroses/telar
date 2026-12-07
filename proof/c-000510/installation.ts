import { answer, childrenEnded, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const owner = role("owner", { view: "all" });
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [owner, worker] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const desk = protocol("desk", {
  data: fields({}), states: ["idle", "done"], start: "idle", final: ["done"], standing: ["idle"],
  steps: [step("close", { from: "idle", to: "done", needs: [answer(owner, done)], then: [] })],
});
const decide = protocol("decide", {
  data: fields({}), states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("decide", { from: "open", to: "done", needs: [answer(owner, done)], then: [] })],
});
const task = protocol("task", {
  data: fields({}), states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("finish", { from: "open", to: "done", needs: [answer(worker, done)], then: [] })],
});
const part = protocol("part", {
  data: fields({}), states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("finish", { from: "open", to: "done", needs: [answer(worker, done)], then: [] })],
});
const stall = protocol("stall", {
  data: fields({}), states: ["waiting", "done"], start: "waiting", final: ["done"], children: [part],
  steps: [step("merge", { from: "waiting", to: "done", needs: [childrenEnded({ protocol: part, allowEmpty: false })], then: [] })],
});
const opts: StandardSchema<Record<string, never>> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const fake = defineRunner({ id: "acme/runner/fake/1", options: opts,
  wake({ seat, prompt, ref }, p) {
    const args = ref ? ["wake-resume", ref] : ["wake-new", seat.seat];
    const j = JSON.parse(p.process({ executable: "fake-agent", args, stdin: prompt }).stdout);
    return { ref: j.ref, state: j.state, holder: { runner: "fake", thread: j.ref, pollRecentTurns: "3" } };
  },
  poll({ ref }, p) { return JSON.parse(p.process({ executable: "fake-agent", args: ["poll", ref] }).stdout); },
  end({ ref }, p) { p.process({ executable: "fake-agent", args: ["end", ref] }); },
});
export const acme = defineInstallation({ name: "acme", capabilities: ["process"], runners: [fake],
  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [owner, worker], classes: [ops], root: desk,
    protocols: [desk, decide, task, part, stall],
    roster: { bindings: { owner: { by: "all" }, worker: { by: "all" } }, seating: {}, caps: {},
      grants: { acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] } } as never } }) });
export const { declare, call } = acme;
