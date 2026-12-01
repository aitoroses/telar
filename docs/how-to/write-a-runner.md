# How to use and write a seat runner

Every installation lists the runners its teams may pick — there is no implicit default. Start by listing `claudeCodeRunner` from `telar/std` with the `process` grant, then follow its implementation (`packages/telar/src/std/claude-code.ts`) to write your own runner with `defineRunner`.

## 0. Use `claudeCodeRunner` from `telar/std`

```ts
import { defineInstallation } from "telar/spec";
import { claudeCodeRunner } from "telar/std";

export const acme = defineInstallation({
  name: "acme",
  capabilities: ["process"],
  runners: [claudeCodeRunner],
  spec: ({ name }) => ({
    /* ...protocols, roles, classes... */
    roster: { seating: {}, caps: {}, grants: { "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } } },
  }),
});
export const { declare, call } = acme;
```

In `telar.config.ts`: `seating: { runner: "telar.std/runner/claude-code/1", options: { model: "sonnet", effort: "high" } }`.

## 1. Define a custom runner (following `claudeCodeRunner`)

`claudeCodeRunner` is built on `defineRunner` and `powers.process`. For any other tool, pick a `RunnerId` (`<installation>/runner/<name>/<v>`), supply a Standard Schema v1 `options` validator (or `Schema.toStandardSchemaV1(...)` with Effect Schema), and implement `wake`, `poll`, and `end`:

```ts
import { defineInstallation, defineRunner, type StandardSchema } from "telar/spec";

interface FakeOptions { readonly model?: string }

const fakeOptionsSchema: StandardSchema<FakeOptions> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate(raw) {
      if (raw === undefined) return { value: {} };
      if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
        return { issues: [{ message: "options must be an object" }] };
      }
      const obj = raw as Record<string, unknown>;
      for (const [k, v] of Object.entries(obj)) {
        if (k !== "model") return { issues: [{ path: [k], message: `unknown option ${k}` }] };
        if (typeof v !== "string" || v.length === 0) return { issues: [{ path: [k], message: "model must be non-empty" }] };
      }
      return { value: obj as FakeOptions };
    },
  },
};

export const fakeRunner = defineRunner({
  id: "acme/runner/fake/1",
  options: fakeOptionsSchema,
  wake({ seat, prompt, ref, options }, powers) {
    const args = ref === undefined ? ["spawn", seat.seat] : ["tell", ref];
    if (options.model !== undefined) args.push("--model", options.model);
    const out = powers.process({
      executable: "fake-agent",
      args,
      stdin: prompt,
      env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` },
    });
    const reply = JSON.parse(out.stdout) as { id: string };
    return {
      ref: reply.id,
      state: "working",
      holder: { runner: "fake", thread: reply.id, ...(options.model ? { model: options.model } : {}) },
    };
  },
  poll({ ref }, powers) {
    const out = powers.process({ executable: "fake-agent", args: ["poll", ref] });
    return { ref, ...(JSON.parse(out.stdout) as { state: "working" | "idle" | "ended" }) };
  },
  end({ seat, ref }, powers) {
    powers.process({ executable: "fake-agent", args: ["end", ref, seat.seat] });
  },
});
```

## 2. Register the runner, capability, and grant

Pass `runners: [claudeCodeRunner, fakeRunner]` and `capabilities: ["process"]` to `defineInstallation`, and grant each runner's binary under its id's namespace in `roster.grants`:

```ts
export const acme = defineInstallation({
  name: "acme",
  capabilities: ["process"],
  runners: [claudeCodeRunner, fakeRunner],
  spec: ({ name }) => ({
    /* ...protocols, roles, classes... */
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] } } },
  }),
});
export const { declare, call } = acme;
```

## 3. Select the runner and prove it against a fake binary

In `telar.config.ts`:

```ts
import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { runner: "acme/runner/fake/1", options: { model: "sonnet" } } });
```

Put an executable `fake-agent` on `PATH` printing `{"id":"thread-1"}` on `spawn`, `{"state":"idle","work":[...]}` on `poll`, and exiting `0` on `tell` and `end`:

```sh
telar check
PATH="$PWD/bin:$PATH" telar host --once
```

- `telar check` rejects unknown or omitted runners and invalid options in `tsrs` first and via `UNKNOWN_RUNNER` / `INVALID_SEATING` admission second.
- Dropping a binary from `roster.grants[<runner-namespace>].process` fails `telar host --once` with `GRANT_REFUSED`; removing it from `PATH` fails with `RUNNER_NOT_FOUND`.

## 4. Verify with the runner contract suite

Run `checkRunner` from `telar/contract` in your unit tests (the same suite `claudeCodeRunner` passes) to prove `wake`, resume, `poll` work deduplication, `ended` → `end`, and `GRANT_REFUSED`:

```ts
import { checkRunner } from "telar/contract";
import { fakeRunner } from "./fake-runner.js";

const violations = checkRunner(fakeRunner, {
  options: { model: "sonnet" },
  invalidOptions: [{ options: { bogus: "x" }, path: ["bogus"] }],
  powers: fakePowers,
  onPhase: (phase) => setFakePhase(phase),
});
// Expect violations to be [].
```
