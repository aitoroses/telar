import { answer, contract, defineInstallation, defineRunner, defineClass, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const empty = contract("empty", {});
const work = protocol("work", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [
  step("start", { from: "open", to: "mid", needs: [answer(w, empty)] }),
  step("stop", { from: "mid", to: "done", needs: [answer(w, empty)], optional: true }),
] });
const opts: StandardSchema<Record<string, never>> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const fake = defineRunner({ id: "acme/runner/fake/1", options: opts,
  wake({ seat, prompt, ref }, p) {
    const args = ref ? ["wake-resume", ref] : ["wake-new", seat.seat];
    const j = JSON.parse(p.process({ executable: "fake-agent", args, stdin: prompt }).stdout);
    return { ref: j.ref, state: j.state, holder: { runner: "fake", thread: j.ref } };
  },
  poll({ ref }, p) { return JSON.parse(p.process({ executable: "fake-agent", args: ["poll", ref] }).stdout); },
  end({ ref }, p) { p.process({ executable: "fake-agent", args: ["end", ref] }); },
});
export const acme = defineInstallation({ name: "acme", capabilities: ["process"], runners: [fake],
  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] } } as never } }) });
export const { declare, call } = acme;
