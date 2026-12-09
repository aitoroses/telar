<a id="how-to-use-and-write-a-seat-runner"></a>
# Write a seat runner

Wire std's [`claudeCodeRunner`](../reference/runners.md#claudecoderunner), write a custom [runner](../learn/04-world-and-powers.md#runner) with [`defineRunner`](../reference/runners.md#definerunner), and prove it with [`checkRunner`](../reference/contract.md#checkrunner).

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, cases, and protocols.
- [03. Roles, seats, and views](../learn/03-roles-seats-and-views.md) — seats, debts, and views.
- [04. World and powers](../learn/04-world-and-powers.md#runner) — world, powers, grants, and runners.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

<a id="0-use-claudecoderunner-from-telarstd"></a>
## 1. Wire std's Claude Code runner

List [`claudeCodeRunner`](../reference/runners.md#claudecoderunner) in [`defineInstallation`](../reference/spec-core.md#defineinstallation) with `capabilities: ["process"]` and grant `claude` under `roster.grants["telar.std"]` ([Standard runner](../reference/runners.md#standard-runner-telarstdrunnerclaude-code1)).

```ts
// fold-start
import { answer, contract, defineClass, defineInstallation, installation, protocol, role, step, t } from "telar/spec";
import { claudeCodeRunner } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const task = protocol("task", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done", needs: [answer(lead, done)] })] });
// fold-end
export const acme = defineInstallation({
  name: "acme", capabilities: ["process"], runners: [claudeCodeRunner],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: task, protocols: [task],
    roster: { seating: {}, caps: {}, grants: { "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } } },
  }),
});
export const { declare, call } = acme;
```

Select the runner in `telar.config.ts` and validate with [`telar check`](../reference/cli.md#telar-check):

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { runner: "telar.std/runner/claude-code/1", options: { model: "sonnet", effort: "high" } } });
EOF
telar check
```

<a id="1-define-a-custom-runner-following-claudecoderunner"></a>
## 2. Write a custom runner

Pick a [`RunnerId`](../reference/runners.md#runnerid) (`<installation>/runner/<name>/<v>`), supply a synchronous [`StandardSchema`](../reference/spec-wire-types.md#standardschema) v1 validator for `options`, and implement `wake`, `poll`, and an idempotent `end` with [`defineRunner`](../reference/runners.md#definerunner) ([Shape](../reference/runners.md#shape), [When the host calls wake, poll, and end](../reference/runners.md#when-the-host-calls-wake-poll-and-end)).

```ts
import { defineRunner, RunnerError, type RunnerState, type RunnerWork, type StandardSchema } from "telar/spec";

export interface FakeOptions { readonly model?: string }
const fakeOptions: StandardSchema<FakeOptions> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => {
    if (raw === undefined) return { value: {} };
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return { issues: [{ message: "options must be an object" }] };
    const out: { model?: string } = {};
    for (const [k, v] of Object.entries(raw)) {
      if (k !== "model") return { issues: [{ path: [k], message: `unknown option ${k}` }] };
      if (typeof v !== "string" || v.length === 0) return { issues: [{ path: [k], message: "model must be non-empty" }] };
      out.model = v;
    }
    return { value: out };
  } },
};

export const fakeRunner = defineRunner({
  id: "acme/runner/fake/1", options: fakeOptions,
  wake({ seat, prompt, ref, options }, powers) {
    const args = ref === undefined ? ["spawn", seat.seat] : ["tell", ref];
    if (options.model !== undefined) args.push("--model", options.model);
    const out = powers.process({ executable: "fake-agent", args, stdin: prompt, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    const reply = JSON.parse(out.stdout) as { readonly id: string };
    return { ref: reply.id, state: "working", holder: { runner: "fake", thread: reply.id, ...(options.model !== undefined ? { model: options.model } : {}) } };
  },
  poll({ ref }, powers) {
    const out = powers.process({ executable: "fake-agent", args: ["poll", ref] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    const reply = JSON.parse(out.stdout) as { readonly state: RunnerState; readonly work?: readonly RunnerWork[] };
    return { ref, state: reply.state, ...(reply.work !== undefined ? { work: reply.work } : {}) };
  },
  end({ seat, ref }, powers) {
    const out = powers.process({ executable: "fake-agent", args: ["end", ref, seat.seat] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
  },
});
```

<a id="4-verify-with-the-runner-contract-suite"></a>
## 3. Prove it with the runner contract

Save a Node test module (`runner.test.ts`), separate from the QuickJS installation module, and run [`checkRunner`](../reference/contract.md#checkrunner) across `"work"` and `"ended"` phases ([Contract suite](../reference/runners.md#contract-suite-telarcontract)).

```ts
// fold-start
import assert from "node:assert/strict";
import { checkRunner, type RunnerSubject } from "telar/contract";
import { fakeFiles, fakeRead, type WorldPowers } from "telar/spec";
const reply = (stdout: string) => ({ exitCode: 0, stdout, stderr: "", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" });
// fold-end
export function proveFakeRunner(runner: RunnerSubject<{ readonly model?: string }>): void {
  let phase: "work" | "ended" = "work";
  const work = [{ id: "turn-1", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" }];
  const fakePowers: WorldPowers = {
    roots: {}, files: fakeFiles(), read: fakeRead(), network: () => { throw new Error("unused"); },
    process: ({ args = [] }) => {
      const [cmd, target = "thread-1"] = args;
      if (cmd === "spawn") return reply(JSON.stringify({ id: "thread-1" }));
      if (cmd === "tell") return reply(JSON.stringify({ id: target }));
      if (cmd === "poll") return reply(JSON.stringify(phase === "ended" ? { state: "ended" } : { state: "idle", work }));
      return reply("{}");
    },
  };
  assert.deepEqual(checkRunner(runner, {
    options: { model: "sonnet" }, invalidOptions: [{ options: { bogus: "x" }, path: ["bogus"] }],
    powers: fakePowers, onPhase: (next) => { phase = next; },
  }), []);
}
```

<a id="2-register-the-runner-capability-and-grant"></a><a id="3-select-the-runner-and-prove-it-against-a-fake-binary"></a>
## Complete result

Save `installation.ts` with `runners`, `capabilities: ["process"]`, a process grant under each runner's namespace ([Installation runners and typing chain](../reference/runners.md#installation-runners-and-typing-chain)), and the plugin entry points (`declare` and `call`):

```ts
// fold-start
import { answer, contract, defineClass, defineInstallation, defineRunner, installation, protocol, role, RunnerError, step, t, type RunnerState, type RunnerWork, type StandardSchema } from "telar/spec";
import { claudeCodeRunner } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const task = protocol("task", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done", needs: [answer(lead, done)] })] });
const fakeOptions: StandardSchema<{ readonly model?: string }> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => {
    if (raw === undefined) return { value: {} };
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return { issues: [{ message: "options must be an object" }] };
    const out: { model?: string } = {};
    for (const [k, v] of Object.entries(raw)) {
      if (k !== "model") return { issues: [{ path: [k], message: `unknown option ${k}` }] };
      if (typeof v !== "string" || v.length === 0) return { issues: [{ path: [k], message: "model must be non-empty" }] };
      out.model = v;
    }
    return { value: out };
  } },
};
// fold-end
export const fakeRunner = defineRunner({
  id: "acme/runner/fake/1", options: fakeOptions,
  wake({ seat, prompt, ref, options }, powers) {
    const args = ref === undefined ? ["spawn", seat.seat] : ["tell", ref];
    if (options.model !== undefined) args.push("--model", options.model);
    const out = powers.process({ executable: "fake-agent", args, stdin: prompt, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    const reply = JSON.parse(out.stdout) as { readonly id: string };
    return { ref: reply.id, state: "working", holder: { runner: "fake", thread: reply.id, ...(options.model !== undefined ? { model: options.model } : {}) } };
  },
  poll({ ref }, powers) {
    const out = powers.process({ executable: "fake-agent", args: ["poll", ref] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    const reply = JSON.parse(out.stdout) as { readonly state: RunnerState; readonly work?: readonly RunnerWork[] };
    return { ref, state: reply.state, ...(reply.work !== undefined ? { work: reply.work } : {}) };
  },
  end({ seat, ref }, powers) {
    const out = powers.process({ executable: "fake-agent", args: ["end", ref, seat.seat] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
  },
});
export const acme = defineInstallation({
  name: "acme", capabilities: ["process"], runners: [claudeCodeRunner, fakeRunner],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: task, protocols: [task],
    roster: { seating: {}, caps: {}, grants: {
      "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] },
      acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] },
    } },
  }),
});
export const { declare, call } = acme;
```

Create an executable `bin/fake-agent` stub, configure `telar.config.ts` with an initial `task`, validate with [`telar check`](../reference/cli.md#telar-check), wake the seat with [`telar host`](../reference/cli.md#telar-host), inspect the running case with [`telar status`](../reference/cli.md#telar-status) and its active seat with [`telar case c-000001 --json`](../reference/cli.md#telar-case) (which lists the bound seat in `waitingOn` and shows the runner thread in `status.thread` when a seat gets stuck), and run `runner.test.ts`. See [Refusals](../reference/runners.md#refusals) for admission and grant refusal codes.

```sh
mkdir -p bin
cat <<'EOF' > bin/fake-agent
#!/bin/sh
case "$1" in
  spawn) printf '{"id":"thread-1"}\n' ;;
  tell) printf '{"id":"%s"}\n' "$2" ;;
  poll) printf '{"state":"idle","work":[{"id":"turn-1","startedAt":"2026-01-01T00:00:00Z","endedAt":"2026-01-01T00:00:01Z"}]}\n' ;;
esac
EOF
chmod +x bin/fake-agent
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";
export default {
  ...installation.config({ name: "acme", seating: { runner: "acme/runner/fake/1", options: { model: "sonnet" } } }),
  initialCases: [{ kind: "open", protocol: "task", data: {} }],
};
EOF
telar check
PATH="$PWD/bin:$PATH" telar host --once
telar status
telar case c-000001 --json
node --input-type=module -e 'import { fakeRunner } from "./installation.ts"; import { proveFakeRunner } from "./runner.test.ts"; proveFakeRunner(fakeRunner);'
```
