import { describe, expect, it } from "vitest";
import { checkAction } from "../src/contract.js";
import {
  ActionError,
  contract,
  defineAction,
  defineInstallation,
  fakeFiles,
  fakeRead,
  t,
  type WorldPowers,
  type WorldProcessRequest,
} from "../src/spec.js";
import { stdActions } from "../src/std.js";

function world(
  reply: (req: WorldProcessRequest) => { exitCode?: number; stdout?: string; stderr?: string },
): WorldPowers & { readonly calls: WorldProcessRequest[] } {
  const calls: WorldProcessRequest[] = [];
  return {
    calls,
    roots: {},
    files: fakeFiles(),
    read: fakeRead(),
    network: () => {
      throw new Error("unexpected network call");
    },
    process: (req) => {
      calls.push(req);
      const out = reply(req);
      return {
        exitCode: out.exitCode ?? 0,
        stdout: out.stdout ?? "",
        stderr: out.stderr ?? "",
        startedAt: "2026-01-01T00:00:00Z",
        endedAt: "2026-01-01T00:00:01Z",
      };
    },
  };
}

const echoInput = contract("echo-in", { text: t.string() });
const echoOutput = contract("echo-out", { text: t.string() });

const echo = defineAction({
  id: "contract/action/echo/1",
  input: echoInput,
  output: echoOutput,
  run: ({ text }) => {
    if (text.length === 0) throw new ActionError("EMPTY_TEXT", "text must not be empty");
    return { text };
  },
});

describe("checkAction", () => {
  it("passes a JS action that refuses with a code", () => {
    expect(
      checkAction(echo, {
        cases: [{ input: { text: "hi" } }, { input: { text: "" }, code: "EMPTY_TEXT" }],
      }),
    ).toEqual([]);
  });

  it("passes std git-fetch, which fetches in the repo dir and refuses an option-like rev", () => {
    const fetched = world(() => ({ stdout: "" }));
    expect(
      checkAction(stdActions.gitFetch, {
        cases: [
          { input: { repoDir: "repo", rev: "main" }, powers: fetched },
          {
            input: { repoDir: "repo", rev: "--upload-pack=x" },
            powers: fetched,
            code: "INVALID_INPUT",
          },
          {
            input: { repoDir: "repo", rev: "gone" },
            powers: world(() => ({ exitCode: 128, stderr: "fatal: no such ref" })),
            code: "GIT_COMMAND_FAILED",
          },
        ],
      }),
    ).toEqual([]);
    expect(fetched.calls[0]).toEqual({
      executable: "git",
      args: ["fetch", "-q", "origin", "main"],
      cwd: "repo",
    });
  });

  it("passes std git-grep-count, which parses counts and reads no match as none", () => {
    const counted = world(() => ({ stdout: "src/a.ts:3\nsrc/b.ts:1\n" }));
    const input = { repoDir: "repo", pattern: "node:fs", paths: ["src"] };
    expect(
      checkAction(stdActions.gitGrepCount, {
        cases: [
          { input, powers: counted },
          { input, powers: world(() => ({ exitCode: 1 })) },
        ],
      }),
    ).toEqual([]);
    expect(stdActions.gitGrepCount.run(input, counted)).toEqual([
      { file: "src/a.ts", count: 3 },
      { file: "src/b.ts", count: 1 },
    ]);
  });

  it("reports an action that swallows a grant refusal", () => {
    const swallow = defineAction({
      id: "contract/action/swallow/1",
      input: echoInput,
      output: echoOutput,
      run: ({ text }, powers) => {
        try {
          return { text: powers.process({ executable: "/bin/echo", args: [text] }).stdout };
        } catch {
          return { text };
        }
      },
    });
    const rules = checkAction(swallow, {
      cases: [{ input: { text: "hi" }, powers: world(() => ({ stdout: "hi" })) }],
    }).map((v) => v.rule);
    expect(rules).toEqual(["grant"]);
  });

  it("reports an action that swallows a read grant refusal and passes one that propagates it", () => {
    const swallowRead = defineAction({
      id: "contract/action/swallow-read/1",
      input: echoInput,
      output: echoOutput,
      run: ({ text }, powers) => {
        try {
          return { text: powers.read.case("c-000001")?.state ?? text };
        } catch {
          return { text };
        }
      },
    });
    const propagateRead = defineAction({
      id: "contract/action/propagate-read/1",
      input: echoInput,
      output: echoOutput,
      run: ({ text }, powers) => ({ text: powers.read.case("c-000001")?.state ?? text }),
    });
    expect(
      checkAction(swallowRead, {
        cases: [{ input: { text: "hi" }, powers: world(() => ({})) }],
      }).map((v) => v.rule),
    ).toEqual(["grant"]);
    expect(
      checkAction(propagateRead, {
        cases: [{ input: { text: "hi" }, powers: world(() => ({})) }],
      }),
    ).toEqual([]);
  });

  it("reports a bare error and an outcome that changes on repeat", () => {
    let calls = 0;
    const flaky = defineAction({
      id: "contract/action/flaky/1",
      input: echoInput,
      output: echoOutput,
      run: ({ text }) => {
        calls += 1;
        if (calls % 2 === 0) throw new TypeError("boom");
        return { text };
      },
    });
    const rules = checkAction(flaky, { cases: [{ input: { text: "hi" } }] }).map((v) => v.rule);
    expect(rules).toEqual(["repeat"]);
  });

  it("refuses an installation that lists an action outside its namespace", () => {
    expect(() =>
      defineInstallation({
        name: "acme",
        actions: [echo],
        spec: () => {
          throw new Error("unused");
        },
      }),
    ).toThrow(/must belong to installation "acme"/);
  });
});
