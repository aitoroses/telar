import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const pr = contract("pr", { repo: t.string({ nonEmpty: true }), head: t.string({ nonEmpty: true }) });
const params: StandardSchema<{ readonly executable: string }> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => {
  const executable = typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
  return typeof executable === "string" && executable.length > 0 ? { value: { executable } } : { issues: [{ path: ["executable"], message: "executable must be a non-empty string" }] };
} } };
const pull = defineObserver({ id: "acme/observe/pull/1", params,
  observe: ({ check, args, params }, powers) => {
    const out = powers.process({ executable: params.executable, args: [], stdin: JSON.stringify({ check, args }) }).stdout.trim();
    if (out === "merged") return { ok: true };
    if (out === "none") return { ok: null, unobservable: "no pull request has head d4606e8e in acme/api" } as never;
    return { ok: null };
  } });
const merged = check("github.merged", { input: pr, observe: { observer: "acme/observe/pull/1", params: { executable: "__PULLS__" } } });
const data = fields({ repo: t.string({ nonEmpty: true }), head: t.string({ nonEmpty: true }) });
const work = protocol("work", { data, states: ["merge-requested", "done"], start: "merge-requested", final: ["done"],
  steps: [step("merged", { from: "merge-requested", to: "done", needs: [merged({ repo: data.repo, head: data.head })] })] });
export const acme = defineInstallation({ name: "acme", observers: [pull], capabilities: ["process"],
  spec: ({ name }: { readonly name: string }) => installation({
    name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "__PULLS__", args: [] }] } } },
  }) });
export const { declare, call } = acme;
