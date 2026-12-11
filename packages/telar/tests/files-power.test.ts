import { afterEach, describe, expect, it } from "vitest";
import { PowerError, fakeFiles, hostWorldPowers } from "../src/powers.js";
import {
  compile,
  defineClass,
  fields,
  installation,
  protocol,
  role,
  step,
  type GranteeGrantsDecl,
} from "../src/spec.js";

const g = globalThis as Record<string, unknown>;
const setBridge = (fn?: (reqJson: string) => string): void => {
  if (fn) g["__telar_files"] = fn;
  else delete g["__telar_files"];
};

function expectPowerCode(fn: () => unknown, code: string): void {
  try {
    fn();
    expect.unreachable(`expected PowerError(${code})`);
  } catch (err) {
    if (!(err instanceof PowerError)) expect.unreachable(`expected PowerError, got ${String(err)}`);
    expect(err.code).toBe(code);
  }
}

afterEach(() => setBridge());

describe("hostWorldPowers().files", () => {
  it("refuses absent bridge, forwards ops, decodes replies, and checks malformed responses", () => {
    expectPowerCode(() => hostWorldPowers().files.read("workspaces", "a.txt"), "GRANT_REFUSED");
    expectPowerCode(
      () => hostWorldPowers().files.write("workspaces", "a.txt", "hi"),
      "GRANT_REFUSED",
    );
    expectPowerCode(() => hostWorldPowers().files.remove("workspaces", "a.txt"), "GRANT_REFUSED");
    expectPowerCode(
      () => hostWorldPowers().files.removeDir("workspaces", "seat-a"),
      "GRANT_REFUSED",
    );
    expectPowerCode(() => hostWorldPowers().files.mode?.("workspaces"), "GRANT_REFUSED");

    const seen: unknown[] = [];
    setBridge((raw) => {
      const req: unknown = JSON.parse(raw);
      seen.push(req);
      const op: unknown =
        typeof req === "object" && req !== null ? Reflect.get(req, "op") : undefined;
      const root: unknown =
        typeof req === "object" && req !== null ? Reflect.get(req, "root") : undefined;
      const path: unknown =
        typeof req === "object" && req !== null ? Reflect.get(req, "path") : undefined;
      if (op === "read") {
        return JSON.stringify({
          ok: true,
          content: path === "missing.txt" ? null : "hello",
        });
      }
      if (op === "write") return JSON.stringify({ ok: true });
      if (op === "removeDir") return JSON.stringify({ ok: true, removed: path === "seat-a" });
      if (op === "mode") {
        const mode = root === "workspaces" ? "read-write" : root === "config" ? "read" : null;
        return JSON.stringify({ ok: true, mode });
      }
      return JSON.stringify({ ok: true, removed: path === "a.txt" });
    });

    expect(hostWorldPowers().files.read("workspaces", "a.txt")).toBe("hello");
    expect(hostWorldPowers().files.read("workspaces", "missing.txt")).toBeUndefined();
    hostWorldPowers().files.write("workspaces", "a.txt", "next");
    expect(hostWorldPowers().files.remove("workspaces", "a.txt")).toBe(true);
    expect(hostWorldPowers().files.remove("workspaces", "missing.txt")).toBe(false);
    expect(hostWorldPowers().files.removeDir("workspaces", "seat-a")).toBe(true);
    expect(hostWorldPowers().files.removeDir("workspaces", "missing")).toBe(false);
    expect(hostWorldPowers().files.mode?.("workspaces")).toBe("read-write");
    expect(hostWorldPowers().files.mode?.("config")).toBe("read");
    expect(hostWorldPowers().files.mode?.("other")).toBeUndefined();
    expect(seen).toEqual([
      { op: "read", root: "workspaces", path: "a.txt" },
      { op: "read", root: "workspaces", path: "missing.txt" },
      { op: "write", root: "workspaces", path: "a.txt", content: "next" },
      { op: "remove", root: "workspaces", path: "a.txt" },
      { op: "remove", root: "workspaces", path: "missing.txt" },
      { op: "removeDir", root: "workspaces", path: "seat-a" },
      { op: "removeDir", root: "workspaces", path: "missing" },
      { op: "mode", root: "workspaces" },
      { op: "mode", root: "config" },
      { op: "mode", root: "other" },
    ]);

    setBridge(() => JSON.stringify({ ok: false, code: "FILES_ERROR", message: "boom" }));
    expectPowerCode(() => hostWorldPowers().files.read("workspaces", "a.txt"), "FILES_ERROR");

    setBridge(() => JSON.stringify({ ok: true, content: 42 }));
    expectPowerCode(() => hostWorldPowers().files.read("workspaces", "a.txt"), "POWER_ERROR");

    setBridge(() => JSON.stringify({ ok: true, removed: "yes" }));
    expectPowerCode(() => hostWorldPowers().files.remove("workspaces", "a.txt"), "POWER_ERROR");
    expectPowerCode(() => hostWorldPowers().files.removeDir("workspaces", "seat-a"), "POWER_ERROR");

    setBridge(() => JSON.stringify({ ok: true, mode: "admin" }));
    expectPowerCode(() => hostWorldPowers().files.mode?.("workspaces"), "POWER_ERROR");
  });
});

describe("fakeFiles", () => {
  it("supports in-memory read/write/remove/removeDir, enforces read-only config and root jail", () => {
    const open = fakeFiles();
    expect(open.read("workspaces", "a.txt")).toBeUndefined();
    open.write("workspaces", "./nested/a.txt", "v1");
    expect(open.read("workspaces", "nested/a.txt")).toBe("v1");
    expect(open.remove("workspaces", "nested/a.txt")).toBe(true);
    expect(open.remove("workspaces", "nested/a.txt")).toBe(false);
    open.write("workspaces", "seat-1/a/b.txt", "one");
    open.write("workspaces", "seat-1/top.txt", "top");
    open.write("workspaces", "seat-10/keep.txt", "ten");
    open.write("workspaces", "plain.txt", "file");
    expect(open.removeDir("workspaces", "seat-1")).toBe(true);
    expect(open.removeDir("workspaces", "seat-1")).toBe(false);
    expect(open.read("workspaces", "seat-1/a/b.txt")).toBeUndefined();
    expect(open.read("workspaces", "seat-1/top.txt")).toBeUndefined();
    expect(open.read("workspaces", "seat-10/keep.txt")).toBe("ten");
    expectPowerCode(() => open.removeDir("workspaces", "plain.txt"), "FILES_ERROR");
    expectPowerCode(() => open.removeDir("workspaces", ""), "GRANT_REFUSED");
    expectPowerCode(() => open.removeDir("workspaces", "."), "GRANT_REFUSED");
    expectPowerCode(() => open.removeDir("workspaces", "seat-10/.."), "GRANT_REFUSED");
    expectPowerCode(() => open.removeDir("workspaces", "../escape"), "GRANT_REFUSED");
    expectPowerCode(() => open.removeDir("config", "sub"), "GRANT_REFUSED");
    expectPowerCode(() => open.write("config", "x.txt", "no"), "GRANT_REFUSED");
    expectPowerCode(() => open.read("workspaces", "../secret.txt"), "GRANT_REFUSED");
    expectPowerCode(() => open.read("workspaces", "/etc/passwd"), "GRANT_REFUSED");

    const scoped = fakeFiles({
      roots: { config: { "cfg.txt": "ok" }, workspaces: {}, ro: { "r.txt": "ro" } },
      readOnly: ["ro"],
    });
    expect(scoped.read("config", "cfg.txt")).toBe("ok");
    expect(scoped.read("ro", "r.txt")).toBe("ro");
    expectPowerCode(() => scoped.write("ro", "r.txt", "x"), "GRANT_REFUSED");
    expectPowerCode(() => scoped.remove("ro", "r.txt"), "GRANT_REFUSED");
    expectPowerCode(() => scoped.removeDir("ro", "sub"), "GRANT_REFUSED");
    expectPowerCode(() => scoped.removeDir("ungranted", "sub"), "GRANT_REFUSED");
    expect(open.mode?.("workspaces")).toBe("read-write");
    expect(open.mode?.("config")).toBe("read");
    expect(scoped.mode?.("config")).toBe("read");
    expect(scoped.mode?.("ro")).toBe("read");
    expect(scoped.mode?.("workspaces")).toBe("read-write");
    expect(scoped.mode?.("ungranted")).toBeUndefined();
    expectPowerCode(() => scoped.read("ungranted", "a.txt"), "GRANT_REFUSED");
  });
});

describe("compile() files grants", () => {
  const lead = role("lead", { view: "all" });
  const ops = defineClass("ops", { authorized: [lead] });
  const root = protocol("main", {
    data: fields({}),
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    steps: [step("close", { from: "open", to: "done" })],
  });

  const compileWithGrants = (grants: GranteeGrantsDecl) =>
    compile(
      installation({
        name: "demo",
        roles: [lead],
        classes: [ops],
        root,
        protocols: [root],
        roster: { seating: {}, caps: {}, grants: { demo: grants } },
      }),
    );

  it("omits empty or absent files grants on wire and admits valid declarations", () => {
    const absent = compileWithGrants({ roots: [{ root: "workspaces" }] });
    const empty = compileWithGrants({ roots: [{ root: "workspaces" }], files: [] });
    expect(absent.roster.grants["demo"]).not.toHaveProperty("files");
    expect(empty.roster.grants["demo"]).not.toHaveProperty("files");
    expect(JSON.stringify(empty)).toBe(JSON.stringify(absent));

    const admitted = compileWithGrants({
      roots: [{ root: "workspaces" }, { root: "cache" }],
      files: [
        { root: "config", mode: "read" },
        { root: "workspaces" },
        { root: "cache", mode: "read" },
      ],
    });
    expect(admitted.roster.grants["demo"]?.files).toEqual([
      { root: "config", mode: "read" },
      { root: "workspaces" },
      { root: "cache", mode: "read" },
    ]);
  });

  it("rejects config write, unknown roots, and duplicate roots", () => {
    expect(() => compileWithGrants({ files: [{ root: "config" }] })).toThrow(
      /only allows mode "read"/,
    );
    expect(() => compileWithGrants({ files: [{ root: "config", mode: "read-write" }] })).toThrow(
      /only allows mode "read"/,
    );
    expect(() =>
      compileWithGrants({ roots: [{ root: "workspaces" }], files: [{ root: "cache" }] }),
    ).toThrow(/must be "config" or declared/);
    expect(() =>
      compileWithGrants({
        roots: [{ root: "workspaces" }],
        files: [{ root: "workspaces" }, { root: "workspaces", mode: "read" }],
      }),
    ).toThrow(/duplicate files grant/);
    expect(() =>
      compileWithGrants({
        roots: [{ root: "." }],
        files: [{ root: "." }],
      }),
    ).toThrow(/must name a subdirectory/);
  });
});
