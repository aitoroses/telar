import { describe, expect, it } from "vitest";
import { checkObserver } from "../src/contract.js";
import { fakeFiles, fakeRead, type WorldPowers, type WorldProcessRequest } from "../src/spec.js";
import { commandObserver } from "../src/std.js";

function world(
  stdout: string,
  exitCode = 0,
  seen: WorldProcessRequest[] = [],
  roots: Readonly<Record<string, string>> = {},
): WorldPowers {
  return {
    files: fakeFiles(),
    read: fakeRead(),
    network: () => {
      throw new Error("unexpected network call");
    },
    roots,
    process: (req) => {
      seen.push(req);
      return {
        exitCode,
        stdout,
        stderr: exitCode === 0 ? "" : "boom",
        startedAt: "2026-01-01T00:00:00Z",
        endedAt: "2026-01-01T00:00:01Z",
      };
    },
  };
}

const measured = '{"ok":true,"evidence":{"durationMs":120,"readings":{"lint-warnings":0}}}';
const args = { repo: "api" };

function observeByRepo(powers: WorldPowers, repo = "api") {
  return commandObserver.dispatch(
    { check: "health.ok", args: { repo }, params: { byRepo: { api: { executable: "h" } } } },
    powers,
  );
}

describe("std's command observer", () => {
  it("keeps the observer contract", () => {
    expect(
      checkObserver(commandObserver, {
        params: { executable: "health", args: ["--json"] },
        invalidParams: [
          { params: { executable: "" }, path: ["executable"] },
          { params: { executable: "health", args: [1] }, path: ["args"] },
          { params: { byRepo: { api: { args: [] } } }, path: ["byRepo", "api", "executable"] },
        ],
        cases: [
          { check: "health.ok", args, powers: world(measured), ok: true },
          { check: "health.ok", args, powers: world('{"ok":false}'), ok: false },
          { check: "health.ok", args, powers: world('{"ok":null}'), ok: null },
          { check: "health.ok", args, powers: world(""), ok: null },
          { check: "health.ok", args, powers: world("[1]"), ok: null },
        ],
      }),
    ).toEqual([]);
  });

  it("sends { check, args, roots } on stdin and picks the entry by repo", () => {
    const seen: WorldProcessRequest[] = [];
    const params = {
      byRepo: { api: { executable: "api-health", args: ["-q"], cwd: "api" } },
      repo: "api",
    };
    const roots = { config: "/etc/inst", data: "/var/lib/inst/roots/data" };
    const answer = commandObserver.observe(
      { check: "health.ok", args, params },
      world(measured, 0, seen, roots),
    );
    expect(answer).toEqual({
      ok: true,
      evidence: { durationMs: 120, readings: { "lint-warnings": 0 } },
    });
    expect(seen).toEqual([
      {
        executable: "api-health",
        args: ["-q"],
        cwd: "api",
        stdin: JSON.stringify({ check: "health.ok", args, roots }),
      },
    ]);
  });

  it("forwards empty roots object on stdin when no roots are granted", () => {
    const seen: WorldProcessRequest[] = [];
    const answer = commandObserver.observe(
      { check: "health.ok", args, params: { executable: "health" } },
      world(measured, 0, seen),
    );
    expect(answer.ok).toBe(true);
    expect(seen[0]?.stdin).toBe(JSON.stringify({ check: "health.ok", args, roots: {} }));
  });

  it("fails on a non-zero exit, a reply that is not JSON, evidence that is not an object, and a missing table entry", () => {
    expect(() => observeByRepo(world("", 2))).toThrow(/observer command exited 2: boom/);
    expect(() => observeByRepo(world("not json"))).toThrow(/invalid observer JSON/);
    expect(() => observeByRepo(world('{"ok":true,"evidence":"x"}'))).toThrow(
      /"evidence" must be an object/,
    );
    expect(() => observeByRepo(world('{"ok":true,"evidence":[1]}'))).toThrow(
      /"evidence" must be an object/,
    );
    expect(() => observeByRepo(world(measured), "web")).toThrow(
      /no observer entry in byRepo for "web"/,
    );
  });
});
