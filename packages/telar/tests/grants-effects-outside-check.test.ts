import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PACKAGE_ROOT, telarBinary } from "./telar-bin.js";

const TSRS_BIN = join(PACKAGE_ROOT, "node_modules", ".bin", "tsrs");

interface EffectResult {
  readonly status: number | null;
  readonly stdout: string;
  readonly stderr: string;
}

function runTelar(
  bin: string,
  args: readonly string[],
  cwd: string,
  input?: string,
): Promise<EffectResult> {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, [...args], { cwd });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk: Buffer) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk: Buffer) => {
      stderr += chunk.toString("utf8");
    });
    child.on("error", reject);
    child.on("close", (status) => {
      resolve({ status, stdout, stderr });
    });
    if (input !== undefined) {
      child.stdin.write(input);
    }
    child.stdin.end();
  });
}

function runGit(cwd: string, args: readonly string[]): string {
  return execFileSync("git", [...args], {
    cwd,
    encoding: "utf8",
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Telar Test",
      GIT_AUTHOR_EMAIL: "telar@example.com",
      GIT_COMMITTER_NAME: "Telar Test",
      GIT_COMMITTER_EMAIL: "telar@example.com",
    },
  }).trim();
}

interface MockGithubState {
  checkStatus: "in_progress" | "completed";
  checkConclusion: "success" | "failure";
  prHead: string;
  mergeCalls: number;
  ungrantedHits: number;
}

async function startMockGithubServer(state: MockGithubState): Promise<{
  readonly authority: string;
  readonly close: () => Promise<void>;
}> {
  const server = createServer((req: IncomingMessage, res: ServerResponse) => {
    const method = req.method ?? "GET";
    const url = req.url ?? "/";
    let body = "";
    req.on("data", (chunk: Buffer) => {
      body += chunk.toString("utf8");
    });
    req.on("end", () => {
      if (url === "/repos/org/demo/pulls/7" && method === "GET") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            number: 7,
            state: "open",
            head: { sha: state.prHead, ref: "feat/ok" },
          }),
        );
        return;
      }
      if (url === `/repos/org/demo/commits/${state.prHead}/check-runs` && method === "GET") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            check_runs: [
              {
                name: "ci/check",
                status: state.checkStatus,
                conclusion: state.checkStatus === "completed" ? state.checkConclusion : null,
              },
            ],
          }),
        );
        return;
      }
      if (url === `/repos/org/demo/commits/${state.prHead}/status` && method === "GET") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ statuses: [] }));
        return;
      }
      if (url === "/repos/org/demo/pulls/7/merge" && method === "PUT") {
        state.mergeCalls += 1;
        const parsed: unknown = JSON.parse(body);
        const sha =
          typeof parsed === "object" &&
          parsed !== null &&
          "sha" in parsed &&
          typeof parsed.sha === "string"
            ? parsed.sha
            : "";
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ merged: true, sha, message: "merged cleanly" }));
        return;
      }
      state.ungrantedHits += 1;
      res.writeHead(404, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "unexpected" }));
    });
  });

  await new Promise<void>((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve());
  });
  const addr = server.address();
  if (addr === null || typeof addr === "string") {
    throw new Error("expected TCP server address");
  }
  return {
    authority: `127.0.0.1:${String(addr.port)}`,
    close: async () => {
      await new Promise<void>((resolve, reject) => {
        server.close((err) => (err ? reject(err) : resolve()));
      });
    },
  };
}

function setupConsumer(
  dir: string,
  authority: string,
  repoDir: string,
): {
  readonly consumerDir: string;
  readonly specFile: string;
  readonly revokedSpecFile: string;
} {
  execFileSync("pnpm", ["pack", "--pack-destination", dir], {
    cwd: PACKAGE_ROOT,
    encoding: "utf8",
  });
  const tgzName = readdirSync(dir).find((f) => f.endsWith(".tgz"));
  if (tgzName === undefined) {
    throw new Error("missing packed tarball");
  }
  const tgzPath = join(dir, tgzName);
  const consumerDir = join(dir, "consumer");
  mkdirSync(consumerDir, { recursive: true });
  writeFileSync(
    join(consumerDir, "package.json"),
    JSON.stringify(
      {
        name: "outside-grants-consumer",
        private: true,
        type: "module",
        dependencies: { telar: `file:${tgzPath}` },
      },
      null,
      2,
    ),
    "utf8",
  );
  execFileSync("pnpm", ["install", "--offline", "--ignore-scripts"], {
    cwd: consumerDir,
    stdio: "pipe",
  });
  writeFileSync(
    join(consumerDir, "tsconfig.json"),
    JSON.stringify(
      {
        compilerOptions: {
          target: "ES2024",
          module: "NodeNext",
          moduleResolution: "NodeNext",
          lib: ["ES2024"],
          types: [],
          strict: true,
          exactOptionalPropertyTypes: true,
          noUncheckedIndexedAccess: true,
          noEmit: true,
          skipLibCheck: true,
        },
        include: ["spec.ts", "negative.ts"],
      },
      null,
      2,
    ),
    "utf8",
  );

  writeFileSync(
    join(consumerDir, "spec.ts"),
    `import { compile, defineClass, fields, installation, protocol, role, step, t } from "telar/spec";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const root = protocol("work", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({ title: t.string({ nonEmpty: true }) }),
  steps: [step("finish", { from: "open", to: "done" })],
});

export const grantedSpec = compile(
  installation({
    name: "grants-demo",
    governedBy: ops,
    roles: [lead],
    classes: [ops],
    root,
    protocols: [root],
    roster: {
      seating: {},
      caps: {},
      grants: {
        "telar.std": {
          process: [
            { executable: "git", args: ["--version"] },
            { executable: "git", argsPrefix: ["-C", ${JSON.stringify(repoDir)}] },
          ],
          network: [
            {
              scheme: "http",
              authority: ${JSON.stringify(authority)},
              methods: ["GET", "PUT"],
              pathPrefixes: ["/repos/org/demo/"],
            },
          ],
          clock: true,
          git: {
            repos: ["org/demo"],
            pushBranches: ["feat/ok"],
          },
        },
      },
    },
  }),
);

export const revokedSpec = compile(
  installation({
    name: "grants-demo",
    governedBy: ops,
    roles: [lead],
    classes: [ops],
    root,
    protocols: [root],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);
`,
    "utf8",
  );

  writeFileSync(
    join(consumerDir, "negative.ts"),
    `import type { GranteeGrantsDecl } from "telar/spec";

export const badMethod: GranteeGrantsDecl = {
  network: [
    {
      scheme: "http",
      authority: "127.0.0.1:80",
      // @ts-expect-error TRACE is not an allowed HttpMethod
      methods: ["TRACE"],
    },
  ],
};

export const badGit: GranteeGrantsDecl = {
  git: {
    repos: ["org/demo"],
    // @ts-expect-error history rewrite is never grantable
    allowForce: true,
  },
};
`,
    "utf8",
  );

  execFileSync(TSRS_BIN, ["--noEmit", "-p", join(consumerDir, "tsconfig.json")], {
    cwd: consumerDir,
    stdio: "pipe",
  });

  const emitted = execFileSync(
    "node",
    [
      "--input-type=module",
      "-e",
      `import { grantedSpec, revokedSpec } from ${JSON.stringify(join(consumerDir, "spec.ts"))}; process.stdout.write(JSON.stringify({ grantedSpec, revokedSpec }));`,
    ],
    { cwd: consumerDir, encoding: "utf8" },
  );
  const parsed: unknown = JSON.parse(emitted);
  if (
    typeof parsed !== "object" ||
    parsed === null ||
    !("grantedSpec" in parsed) ||
    !("revokedSpec" in parsed)
  ) {
    throw new Error("failed to emit specs");
  }
  const specFile = join(consumerDir, "granted.spec.json");
  const revokedSpecFile = join(consumerDir, "revoked.spec.json");
  writeFileSync(specFile, JSON.stringify(parsed.grantedSpec, null, 2), "utf8");
  writeFileSync(revokedSpecFile, JSON.stringify(parsed.revokedSpec, null, 2), "utf8");
  return { consumerDir, specFile, revokedSpecFile };
}

function setupGitRepos(dir: string): { readonly workDir: string; readonly initialHead: string } {
  const bareDir = join(dir, "remote.git");
  const workDir = join(dir, "work");
  mkdirSync(bareDir, { recursive: true });
  mkdirSync(workDir, { recursive: true });
  runGit(bareDir, ["init", "--bare", "-b", "main"]);
  runGit(workDir, ["init", "-b", "feat/ok"]);
  runGit(workDir, ["remote", "add", "origin", bareDir]);
  writeFileSync(join(workDir, "note.txt"), "hello telar-marker\n", "utf8");
  runGit(workDir, ["add", "note.txt"]);
  runGit(workDir, ["commit", "-m", "init"]);
  runGit(workDir, ["push", "-u", "origin", "feat/ok"]);
  const initialHead = runGit(workDir, ["rev-parse", "HEAD"]);
  return { workDir, initialHead };
}

describe("outside check (telar#125): scoped grants, network power, and git/GitHub/process effects", () => {
  it("enforces grants, network scope, git ADR 0054 rules, and GitHub merge gate from a consumer without telar source", async () => {
    const bin = telarBinary();
    const ghState: MockGithubState = {
      checkStatus: "in_progress",
      checkConclusion: "success",
      prHead: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      mergeCalls: 0,
      ungrantedHits: 0,
    };
    const server = await startMockGithubServer(ghState);
    const dir = mkdtempSync(join(tmpdir(), "telar-grants-outside-"));
    try {
      const { workDir, initialHead } = setupGitRepos(dir);
      const { consumerDir, specFile, revokedSpecFile } = setupConsumer(
        dir,
        server.authority,
        workDir,
      );

      const trailFile = join(consumerDir, "trail.sqlite");
      const applied = await runTelar(
        bin,
        ["apply", "--trail", trailFile, "--spec", specFile, "-"],
        consumerDir,
        "[]",
      );
      expect(applied.status).toBe(0);

      const okProc = await runTelar(
        bin,
        [
          "effect",
          "process",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--",
          "git",
          "--version",
        ],
        consumerDir,
      );
      expect(okProc.status).toBe(0);
      expect(JSON.parse(okProc.stdout)).toMatchObject({ ok: true, result: { exitCode: 0 } });

      const deniedProc = await runTelar(
        bin,
        ["effect", "process", "--spec", specFile, "--grantee", "telar.std", "--", "git", "status"],
        consumerDir,
      );
      expect(deniedProc.status).toBe(1);
      expect(JSON.parse(deniedProc.stderr)).toMatchObject({ ok: false, code: "GRANT_REFUSED" });

      const revokedProc = await runTelar(
        bin,
        [
          "effect",
          "process",
          "--spec",
          revokedSpecFile,
          "--grantee",
          "telar.std",
          "--",
          "git",
          "--version",
        ],
        consumerDir,
      );
      expect(revokedProc.status).toBe(1);
      expect(JSON.parse(revokedProc.stderr)).toMatchObject({ ok: false, code: "GRANT_REFUSED" });

      const okNet = await runTelar(
        bin,
        [
          "effect",
          "network",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--scheme",
          "http",
          "--authority",
          server.authority,
          "--method",
          "GET",
          "--path",
          "/repos/org/demo/pulls/7",
        ],
        consumerDir,
      );
      expect(okNet.status).toBe(0);
      expect(JSON.parse(okNet.stdout)).toMatchObject({ ok: true, result: { status: 200 } });

      const deniedNet = await runTelar(
        bin,
        [
          "effect",
          "network",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--scheme",
          "http",
          "--authority",
          server.authority,
          "--method",
          "DELETE",
          "--path",
          "/repos/org/demo/pulls/7",
        ],
        consumerDir,
      );
      expect(deniedNet.status).toBe(1);
      expect(JSON.parse(deniedNet.stderr)).toMatchObject({ ok: false, code: "GRANT_REFUSED" });
      expect(ghState.ungrantedHits).toBe(0);

      const forcePush = await runTelar(
        bin,
        [
          "effect",
          "git",
          "push",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo-dir",
          workDir,
          "--repo",
          "org/demo",
          "--branch",
          "feat/ok",
          "--force",
        ],
        consumerDir,
      );
      expect(forcePush.status).toBe(1);
      expect(JSON.parse(forcePush.stderr)).toMatchObject({
        ok: false,
        code: "HISTORY_REWRITE_REFUSED",
      });

      const ungrantedBranch = await runTelar(
        bin,
        [
          "effect",
          "git",
          "push",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo-dir",
          workDir,
          "--repo",
          "org/demo",
          "--branch",
          "main",
        ],
        consumerDir,
      );
      expect(ungrantedBranch.status).toBe(1);
      expect(JSON.parse(ungrantedBranch.stderr)).toMatchObject({
        ok: false,
        code: "PUSH_NOT_GRANTED",
      });

      const pinnedPush = await runTelar(
        bin,
        [
          "effect",
          "git",
          "push",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo-dir",
          workDir,
          "--repo",
          "org/demo",
          "--branch",
          "feat/ok",
          "--open-reading-head",
          `feat/ok=${initialHead}`,
        ],
        consumerDir,
      );
      expect(pinnedPush.status).toBe(1);
      expect(JSON.parse(pinnedPush.stderr)).toMatchObject({
        ok: false,
        code: "HEAD_PINNED_BY_READINGS",
      });

      writeFileSync(join(workDir, "note.txt"), "rewritten\n", "utf8");
      runGit(workDir, ["add", "note.txt"]);
      runGit(workDir, ["commit", "--amend", "-m", "amended"]);
      const nonFfPush = await runTelar(
        bin,
        [
          "effect",
          "git",
          "push",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo-dir",
          workDir,
          "--repo",
          "org/demo",
          "--branch",
          "feat/ok",
        ],
        consumerDir,
      );
      expect(nonFfPush.status).toBe(1);
      expect(JSON.parse(nonFfPush.stderr)).toMatchObject({
        ok: false,
        code: "NON_FAST_FORWARD_REFUSED",
      });

      runGit(workDir, ["reset", "--hard", initialHead]);
      writeFileSync(join(workDir, "note.txt"), "hello telar-marker\nline2 telar-marker\n", "utf8");
      runGit(workDir, ["add", "note.txt"]);
      runGit(workDir, ["commit", "-m", "ff"]);
      const ffHead = runGit(workDir, ["rev-parse", "HEAD"]);

      const okPush = await runTelar(
        bin,
        [
          "effect",
          "git",
          "push",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo-dir",
          workDir,
          "--repo",
          "org/demo",
          "--branch",
          "feat/ok",
        ],
        consumerDir,
      );
      expect(okPush.status).toBe(0);
      expect(JSON.parse(okPush.stdout)).toMatchObject({ ok: true, result: { localHead: ffHead } });

      const grepRes = await runTelar(
        bin,
        [
          "effect",
          "git",
          "grep-count",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo-dir",
          workDir,
          "--pattern",
          "telar-marker",
        ],
        consumerDir,
      );
      expect(grepRes.status).toBe(0);
      expect(JSON.parse(grepRes.stdout)).toMatchObject({
        ok: true,
        result: [{ file: "note.txt", count: 2 }],
      });

      const mergePending = await runTelar(
        bin,
        [
          "effect",
          "github",
          "merge",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo",
          "org/demo",
          "--pr",
          "7",
          "--head",
          ghState.prHead,
          "--required-check",
          "ci/check",
          "--required-readings",
          "1",
          "--reading-head",
          ghState.prHead,
          "--api-scheme",
          "http",
          "--api-authority",
          server.authority,
        ],
        consumerDir,
      );
      expect(mergePending.status).toBe(1);
      expect(JSON.parse(mergePending.stderr)).toMatchObject({
        ok: false,
        code: "MERGE_GATE_REFUSED",
      });
      expect(ghState.mergeCalls).toBe(0);

      ghState.checkStatus = "completed";
      ghState.checkConclusion = "success";

      const mergeStaleReading = await runTelar(
        bin,
        [
          "effect",
          "github",
          "merge",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo",
          "org/demo",
          "--pr",
          "7",
          "--head",
          ghState.prHead,
          "--required-check",
          "ci/check",
          "--required-readings",
          "1",
          "--reading-head",
          "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
          "--api-scheme",
          "http",
          "--api-authority",
          server.authority,
        ],
        consumerDir,
      );
      expect(mergeStaleReading.status).toBe(1);
      expect(JSON.parse(mergeStaleReading.stderr)).toMatchObject({
        ok: false,
        code: "MERGE_GATE_REFUSED",
      });
      expect(ghState.mergeCalls).toBe(0);

      const mergeGreen = await runTelar(
        bin,
        [
          "effect",
          "github",
          "merge",
          "--spec",
          specFile,
          "--grantee",
          "telar.std",
          "--repo",
          "org/demo",
          "--pr",
          "7",
          "--head",
          ghState.prHead,
          "--required-check",
          "ci/check",
          "--required-readings",
          "1",
          "--reading-head",
          ghState.prHead,
          "--api-scheme",
          "http",
          "--api-authority",
          server.authority,
        ],
        consumerDir,
      );
      expect(mergeGreen.status).toBe(0);
      expect(JSON.parse(mergeGreen.stdout)).toMatchObject({
        ok: true,
        result: { merged: true, sha: ghState.prHead },
      });
      expect(ghState.mergeCalls).toBe(1);
    } finally {
      rmSync(dir, { recursive: true, force: true });
      await server.close();
    }
  });
});
