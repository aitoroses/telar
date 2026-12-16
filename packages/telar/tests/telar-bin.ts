import { type SpawnSyncReturns, execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { inject } from "vitest";
import type { TelarScenarioV1 } from "../src/scenario.js";

const here = dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT: string = resolve(here, "..", "..", "..");
export const PACKAGE_ROOT: string = resolve(here, "..");
export const SCRATCH_ROOT: string = existsSync("/dev/shm") ? "/dev/shm" : tmpdir();

export const GIT_ENV = {
  ...process.env,
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@example.com",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@example.com",
};

export function telarBinary(): string {
  return inject("telarBin");
}

export function withScratchDir<T>(prefix: string, fn: (dir: string) => T): T {
  const dir = mkdtempSync(join(SCRATCH_ROOT, prefix));
  try {
    return fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** Installs the spec as a fresh installation's spec, runs one host pass and returns `telar status`. */
export function admitWithTelar(spec: unknown): { readonly showJson: string } {
  const bin = telarBinary();
  return withScratchDir("telar-spec-admit-", (dir) => {
    writeFileSync(join(dir, "installation.mjs"), installationModule(spec, []), "utf8");
    const env = {
      ...process.env,
      XDG_CONFIG_HOME: join(dir, "xdg-config"),
      XDG_DATA_HOME: join(dir, "xdg-data"),
      XDG_STATE_HOME: join(dir, "xdg-state"),
    };
    execFileSync(bin, ["init", "./installation.mjs"], { cwd: dir, env, stdio: "pipe" });
    execFileSync(bin, ["host", "--once"], { cwd: dir, env, stdio: "pipe" });
    const showJson = execFileSync(bin, ["status", "--json"], {
      cwd: dir,
      env,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    return { showJson };
  });
}

/** An installation module named `fixture` with this spec, whose `install:test` returns the scenarios. */
function installationModule(spec: unknown, scenarios: readonly unknown[]): string {
  return `const spec = ${JSON.stringify(spec)};
const tests = ${JSON.stringify(scenarios.map((scenario) => ({ scenario })))};
export const fixture = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
`;
}

function specOf(scenario: unknown): unknown {
  return typeof scenario === "object" && scenario !== null && "spec" in scenario
    ? scenario.spec
    : undefined;
}

/** Runs the scenario with `telar test` in a fresh installation whose `install:test` returns it. */
export function spawnTelarTest(dir: string, scenarioJson: string): SpawnSyncReturns<string> {
  const bin = telarBinary();
  const scenario: unknown = JSON.parse(scenarioJson);
  writeFileSync(
    join(dir, "installation.mjs"),
    installationModule(specOf(scenario), [scenario]),
    "utf8",
  );
  const env = {
    ...process.env,
    XDG_CONFIG_HOME: join(dir, ".xdg-config"),
    XDG_DATA_HOME: join(dir, ".xdg-data"),
    XDG_STATE_HOME: join(dir, ".xdg-state"),
  };
  execFileSync(bin, ["init", "./installation.mjs"], {
    cwd: dir,
    env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  return spawnSync(bin, ["test"], { cwd: dir, env, encoding: "utf8" });
}

/** Runs the scenario with `telar test` in a fresh installation and returns its stdout; throws if it fails. */
export function testScenarioWithTelar(dir: string, scenarioJson: string): string {
  const res = spawnTelarTest(dir, scenarioJson);
  if (res.status !== 0) {
    throw new Error(`telar test failed (${res.status}): ${res.stdout}\n${res.stderr}`);
  }
  return res.stdout;
}

export function runScenarioWithTelar(sc: TelarScenarioV1): string {
  return withScratchDir("telar-scenario-test-", (dir) =>
    testScenarioWithTelar(dir, JSON.stringify(sc, null, 2)),
  );
}
