import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { PACKAGE_ROOT, SCRATCH_ROOT, telarBinary } from "./telar-bin.js";

const TSRS_BIN = join(PACKAGE_ROOT, "node_modules", ".bin", "tsrs");
const EXPECTED_TOKEN = "secret-tok-123";

interface CmdResult {
  readonly status: number | null;
  readonly stdout: string;
  readonly stderr: string;
}

function runTelar(
  bin: string,
  args: readonly string[],
  cwd: string,
  env: NodeJS.ProcessEnv,
  input?: string,
): Promise<CmdResult> {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, [...args], { cwd, env });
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

interface ActionCompletedFact {
  readonly case_id: string;
  readonly request: string;
  readonly action: string;
  readonly ok: boolean;
  readonly code?: string;
  readonly output: unknown;
}

function parseCompletedFact(raw: unknown): ActionCompletedFact {
  if (
    typeof raw !== "object" ||
    raw === null ||
    !("case_id" in raw) ||
    !("request" in raw) ||
    !("action" in raw) ||
    !("ok" in raw) ||
    !("output" in raw) ||
    typeof raw.case_id !== "string" ||
    typeof raw.request !== "string" ||
    typeof raw.action !== "string" ||
    typeof raw.ok !== "boolean"
  ) {
    throw new Error("malformed action-completed payload");
  }
  const code = "code" in raw && typeof raw.code === "string" ? raw.code : undefined;
  return {
    case_id: raw.case_id,
    request: raw.request,
    action: raw.action,
    ok: raw.ok,
    ...(code !== undefined ? { code } : {}),
    output: raw.output,
  };
}

function readCompletedActions(trailPath: string): ActionCompletedFact[] {
  const db = new DatabaseSync(trailPath, { readOnly: true });
  try {
    const rows = db
      .prepare("SELECT payload FROM facts WHERE kind = 'action-completed' ORDER BY seq ASC")
      .all();
    return rows.map((row) => {
      const payload = row["payload"];
      if (typeof payload !== "string") {
        throw new Error("expected string payload column");
      }
      const parsed: unknown = JSON.parse(payload);
      return parseCompletedFact(parsed);
    });
  } finally {
    db.close();
  }
}

interface MockGithubState {
  checkStatus: "in_progress" | "completed";
  checkConclusion: "success" | "failure";
  prHead: string;
  mergeCalls: number;
  ungrantedHits: number;
  authorizedRequests: number;
}

async function startMockGithubServer(state: MockGithubState): Promise<{
  readonly authority: string;
  readonly close: () => Promise<void>;
}> {
  const server = createServer((req: IncomingMessage, res: ServerResponse) => {
    const method = req.method ?? "GET";
    const url = req.url ?? "/";
    if (req.headers.authorization === `Bearer ${EXPECTED_TOKEN}`) {
      state.authorizedRequests += 1;
    }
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
        if (req.headers.authorization !== `Bearer ${EXPECTED_TOKEN}`) {
          res.writeHead(401, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ message: "missing bearer token" }));
          return;
        }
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
  readonly grantedSpec: unknown;
  readonly revokedSpec: unknown;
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
    `import {
  action,
  compile,
  contract,
  defineClass,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });

const actionOut = contract("action-out", { ok: t.boolean() });

const runProcess = action("telar.std/action/process/1", {
  input: contract("proc-in", {
    executable: t.string({ nonEmpty: true }),
    args: t.array(t.string()),
  }),
  output: actionOut,
});

const runNetwork = action("telar.std/action/network/1", {
  input: contract("net-in", {
    scheme: t.string({ nonEmpty: true }),
    authority: t.string({ nonEmpty: true }),
    method: t.string({ nonEmpty: true }),
    path: t.string({ nonEmpty: true }),
  }),
  output: actionOut,
});

const readingPin = t.struct({
  branch: t.string({ nonEmpty: true }),
  head: t.string({ nonEmpty: true }),
});

const runGitPush = action("telar.std/action/git-push/1", {
  input: contract("git-push-in", {
    repoDir: t.string({ nonEmpty: true }),
    repo: t.string({ nonEmpty: true }),
    branch: t.string({ nonEmpty: true }),
    force: t.boolean(),
    openReadingHeads: t.array(readingPin),
  }),
  output: actionOut,
});

const runGitGrep = action("telar.std/action/git-grep-count/1", {
  input: contract("git-grep-in", {
    repoDir: t.string({ nonEmpty: true }),
    pattern: t.string({ nonEmpty: true }),
  }),
  output: actionOut,
});

const runGithubMerge = action("telar.std/action/github-merge/1", {
  input: contract("gh-merge-in", {
    repo: t.string({ nonEmpty: true }),
    pr: t.number({ integer: true, min: 1 }),
    head: t.string({ nonEmpty: true }),
    requiredChecks: t.array(t.string({ nonEmpty: true })),
    requiredReadings: t.number({ integer: true, min: 0 }),
    readingHeads: t.array(t.string({ nonEmpty: true })),
    apiScheme: t.string({ nonEmpty: true }),
    apiAuthority: t.string({ nonEmpty: true }),
    secretRef: t.string({ nonEmpty: true }),
  }),
  output: actionOut,
});

const procData = fields({
  executable: t.string({ nonEmpty: true }),
  args: t.array(t.string()),
});
const procProto = protocol("proc", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: procData,
  steps: [
    step("run", {
      from: "open",
      to: "done",
      then: [runProcess({ executable: procData.executable, args: procData.args })],
    }),
  ],
});

const netData = fields({
  scheme: t.string({ nonEmpty: true }),
  authority: t.string({ nonEmpty: true }),
  method: t.string({ nonEmpty: true }),
  path: t.string({ nonEmpty: true }),
});
const netProto = protocol("net", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: netData,
  steps: [
    step("run", {
      from: "open",
      to: "done",
      then: [
        runNetwork({
          scheme: netData.scheme,
          authority: netData.authority,
          method: netData.method,
          path: netData.path,
        }),
      ],
    }),
  ],
});

const pushData = fields({
  repoDir: t.string({ nonEmpty: true }),
  repo: t.string({ nonEmpty: true }),
  branch: t.string({ nonEmpty: true }),
  force: t.boolean(),
  openReadingHeads: t.array(readingPin),
});
const pushProto = protocol("git-push", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: pushData,
  steps: [
    step("run", {
      from: "open",
      to: "done",
      then: [
        runGitPush({
          repoDir: pushData.repoDir,
          repo: pushData.repo,
          branch: pushData.branch,
          force: pushData.force,
          openReadingHeads: pushData.openReadingHeads,
        }),
      ],
    }),
  ],
});

const grepData = fields({
  repoDir: t.string({ nonEmpty: true }),
  pattern: t.string({ nonEmpty: true }),
});
const grepProto = protocol("git-grep", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: grepData,
  steps: [
    step("run", {
      from: "open",
      to: "done",
      then: [runGitGrep({ repoDir: grepData.repoDir, pattern: grepData.pattern })],
    }),
  ],
});

const mergeData = fields({
  repo: t.string({ nonEmpty: true }),
  pr: t.number({ integer: true, min: 1 }),
  head: t.string({ nonEmpty: true }),
  requiredChecks: t.array(t.string({ nonEmpty: true })),
  requiredReadings: t.number({ integer: true, min: 0 }),
  readingHeads: t.array(t.string({ nonEmpty: true })),
  apiScheme: t.string({ nonEmpty: true }),
  apiAuthority: t.string({ nonEmpty: true }),
  secretRef: t.string({ nonEmpty: true }),
});
const mergeProto = protocol("gh-merge", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: mergeData,
  steps: [
    step("run", {
      from: "open",
      to: "done",
      then: [
        runGithubMerge({
          repo: mergeData.repo,
          pr: mergeData.pr,
          head: mergeData.head,
          requiredChecks: mergeData.requiredChecks,
          requiredReadings: mergeData.requiredReadings,
          readingHeads: mergeData.readingHeads,
          apiScheme: mergeData.apiScheme,
          apiAuthority: mergeData.apiAuthority,
          secretRef: mergeData.secretRef,
        }),
      ],
    }),
  ],
});

const allProtocols = [procProto, netProto, pushProto, grepProto, mergeProto];
const allActions = [runProcess, runNetwork, runGitPush, runGitGrep, runGithubMerge];

export const grantedSpec = compile(
  installation({
    name: "grants-demo",
    governedBy: ops,
    roles: [lead],
    classes: [ops],
    root: procProto,
    protocols: allProtocols,
    actions: allActions,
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
    root: procProto,
    protocols: allProtocols,
    actions: allActions,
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

  try {
    execFileSync(TSRS_BIN, ["--noEmit", "-p", join(consumerDir, "tsconfig.json")], {
      cwd: consumerDir,
      encoding: "utf8",
      stdio: "pipe",
    });
  } catch (err: unknown) {
    const out =
      typeof err === "object" && err !== null && "stdout" in err ? String(err.stdout) : "";
    const se = typeof err === "object" && err !== null && "stderr" in err ? String(err.stderr) : "";
    throw new Error(`tsrs failed:\n${out}\n${se}`, { cause: err });
  }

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
  return { consumerDir, grantedSpec: parsed.grantedSpec, revokedSpec: parsed.revokedSpec };
}

function writeInstallationModule(
  consumerDir: string,
  grantedSpec: unknown,
  revokedSpec: unknown,
): void {
  writeFileSync(
    join(consumerDir, "installation.js"),
    `export const declare = { type: "declare", v: 1, name: "grants-demo", fills: [], capabilities: [] };
export const installation = { config: (c) => c };
export { installation as "grants-demo" };
export function call(req) {
  if (req.point === "install:admit" || req.point === "install:pack") {
    return { type: "answer", id: req.id, value: [] };
  }
  if (req.point === "install:spec") {
    return { type: "answer", id: req.id, value: req.args.config.spec };
  }
  return { type: "answer", id: req.id, value: { ok: true } };
}
export const grantedSpec = ${JSON.stringify(grantedSpec)};
export const revokedSpec = ${JSON.stringify(revokedSpec)};
`,
    "utf8",
  );
}

type SpecExport = "grantedSpec" | "revokedSpec";

/** Writes telar.config.ts with the spec and the cases `telar host` opens, each once. */
function selectHostConfig(
  consumerDir: string,
  specExport: SpecExport,
  initialCases: readonly unknown[] = [],
): void {
  writeFileSync(
    join(consumerDir, "telar.config.ts"),
    `import { ${specExport} as spec } from "./installation.js";\n\nexport default { name: "grants-demo", spec, initialCases: ${JSON.stringify(initialCases)} };\n`,
    "utf8",
  );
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

describe("outside check (telar#125): scoped grants, network power, and git/GitHub/process effects via host", () => {
  it("runs step actions through telar host under roster grants, records facts on trail, and replays cleanly", async () => {
    const bin = telarBinary();
    const ghState: MockGithubState = {
      checkStatus: "in_progress",
      checkConclusion: "success",
      prHead: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      mergeCalls: 0,
      ungrantedHits: 0,
      authorizedRequests: 0,
    };
    const server = await startMockGithubServer(ghState);
    const dir = mkdtempSync(join(SCRATCH_ROOT, "telar-grants-outside-"));
    try {
      const { workDir, initialHead } = setupGitRepos(dir);
      const { consumerDir, grantedSpec, revokedSpec } = setupConsumer(
        dir,
        server.authority,
        workDir,
      );

      const xdgConfig = join(dir, "xdg-config");
      const xdgData = join(dir, "xdg-data");
      const xdgState = join(dir, "xdg-state");
      const env: NodeJS.ProcessEnv = {
        ...process.env,
        XDG_CONFIG_HOME: xdgConfig,
        XDG_DATA_HOME: xdgData,
        XDG_STATE_HOME: xdgState,
      };

      const effectVerb = await runTelar(bin, ["effect"], consumerDir, env);
      expect(effectVerb.status).toBe(1);
      expect(effectVerb.stderr).toContain("usage: telar");

      const configHome = join(xdgConfig, "telar", "grants-demo");
      mkdirSync(configHome, { recursive: true });
      writeFileSync(
        join(configHome, "secrets.json"),
        JSON.stringify({ githubToken: EXPECTED_TOKEN }),
        "utf8",
      );

      writeInstallationModule(consumerDir, grantedSpec, revokedSpec);
      let specExport: SpecExport = "grantedSpec";
      const initialCases: unknown[] = [];
      selectHostConfig(consumerDir, specExport);
      const checked = await runTelar(bin, ["check"], consumerDir, env);
      expect(checked.status, checked.stderr).toBe(0);
      const initHost = await runTelar(bin, ["host", "--once"], consumerDir, env);
      expect(initHost.status, initHost.stderr).toBe(0);
      const trailPath = join(xdgData, "telar", "grants-demo", "trail.sqlite");

      const runStepActions = async (
        opens: readonly { readonly protocol: string; readonly data: Record<string, unknown> }[],
      ): Promise<ActionCompletedFact[]> => {
        const before = readCompletedActions(trailPath).length;
        for (const { protocol, data } of opens) {
          const scope = `step-${initialCases.length}`;
          initialCases.push({ kind: "open", protocol, scope, data });
        }
        selectHostConfig(consumerDir, specExport, initialCases);
        const hostPass = await runTelar(bin, ["host", "--once"], consumerDir, env);
        expect(hostPass.status, hostPass.stderr).toBe(0);
        const after = readCompletedActions(trailPath);
        expect(after.length).toBe(before + opens.length);
        return after.slice(before);
      };

      const [
        okProc,
        deniedProc,
        okNet,
        deniedNet,
        forcePush,
        ungrantedBranch,
        pinnedPush,
        mergePending,
      ] = await runStepActions([
        { protocol: "proc", data: { executable: "git", args: ["--version"] } },
        { protocol: "proc", data: { executable: "git", args: ["status"] } },
        {
          protocol: "net",
          data: {
            scheme: "http",
            authority: server.authority,
            method: "GET",
            path: "/repos/org/demo/pulls/7",
          },
        },
        {
          protocol: "net",
          data: {
            scheme: "http",
            authority: server.authority,
            method: "DELETE",
            path: "/repos/org/demo/pulls/7",
          },
        },
        {
          protocol: "git-push",
          data: {
            repoDir: workDir,
            repo: "org/demo",
            branch: "feat/ok",
            force: true,
            openReadingHeads: [],
          },
        },
        {
          protocol: "git-push",
          data: {
            repoDir: workDir,
            repo: "org/demo",
            branch: "main",
            force: false,
            openReadingHeads: [],
          },
        },
        {
          protocol: "git-push",
          data: {
            repoDir: workDir,
            repo: "org/demo",
            branch: "feat/ok",
            force: false,
            openReadingHeads: [{ branch: "feat/ok", head: initialHead }],
          },
        },
        {
          protocol: "gh-merge",
          data: {
            repo: "org/demo",
            pr: 7,
            head: ghState.prHead,
            requiredChecks: ["ci/check"],
            requiredReadings: 1,
            readingHeads: [ghState.prHead],
            apiScheme: "http",
            apiAuthority: server.authority,
            secretRef: "githubToken",
          },
        },
      ]);
      expect(okProc).toMatchObject({ ok: true, output: { exitCode: 0 } });
      expect(deniedProc).toMatchObject({ ok: false, code: "GRANT_REFUSED" });
      expect(okNet).toMatchObject({ ok: true, output: { status: 200 } });
      expect(deniedNet).toMatchObject({ ok: false, code: "GRANT_REFUSED" });
      expect(ghState.ungrantedHits).toBe(0);
      expect(forcePush).toMatchObject({ ok: false, code: "HISTORY_REWRITE_REFUSED" });
      expect(ungrantedBranch).toMatchObject({ ok: false, code: "PUSH_NOT_GRANTED" });
      expect(pinnedPush).toMatchObject({ ok: false, code: "HEAD_PINNED_BY_READINGS" });
      expect(mergePending).toMatchObject({ ok: false, code: "MERGE_GATE_REFUSED" });
      expect(ghState.mergeCalls).toBe(0);

      specExport = "revokedSpec";
      const [revokedProc] = await runStepActions([
        { protocol: "proc", data: { executable: "git", args: ["--version"] } },
      ]);
      expect(revokedProc).toMatchObject({ ok: false, code: "GRANT_REFUSED" });
      specExport = "grantedSpec";

      writeFileSync(join(workDir, "note.txt"), "rewritten\n", "utf8");
      runGit(workDir, ["add", "note.txt"]);
      runGit(workDir, ["commit", "--amend", "-m", "amended"]);
      const [nonFfPush] = await runStepActions([
        {
          protocol: "git-push",
          data: {
            repoDir: workDir,
            repo: "org/demo",
            branch: "feat/ok",
            force: false,
            openReadingHeads: [],
          },
        },
      ]);
      expect(nonFfPush).toMatchObject({ ok: false, code: "NON_FAST_FORWARD_REFUSED" });

      runGit(workDir, ["reset", "--hard", initialHead]);
      writeFileSync(join(workDir, "note.txt"), "hello telar-marker\nline2 telar-marker\n", "utf8");
      runGit(workDir, ["add", "note.txt"]);
      runGit(workDir, ["commit", "-m", "ff"]);
      const ffHead = runGit(workDir, ["rev-parse", "HEAD"]);

      ghState.checkStatus = "completed";
      ghState.checkConclusion = "success";

      const [okPush, grepRes, mergeStaleReading, mergeGreen] = await runStepActions([
        {
          protocol: "git-push",
          data: {
            repoDir: workDir,
            repo: "org/demo",
            branch: "feat/ok",
            force: false,
            openReadingHeads: [],
          },
        },
        {
          protocol: "git-grep",
          data: {
            repoDir: workDir,
            pattern: "telar-marker",
          },
        },
        {
          protocol: "gh-merge",
          data: {
            repo: "org/demo",
            pr: 7,
            head: ghState.prHead,
            requiredChecks: ["ci/check"],
            requiredReadings: 1,
            readingHeads: ["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"],
            apiScheme: "http",
            apiAuthority: server.authority,
            secretRef: "githubToken",
          },
        },
        {
          protocol: "gh-merge",
          data: {
            repo: "org/demo",
            pr: 7,
            head: ghState.prHead,
            requiredChecks: ["ci/check"],
            requiredReadings: 1,
            readingHeads: [ghState.prHead],
            apiScheme: "http",
            apiAuthority: server.authority,
            secretRef: "githubToken",
          },
        },
      ]);
      expect(okPush).toMatchObject({ ok: true, output: { localHead: ffHead } });
      expect(grepRes).toMatchObject({ ok: true, output: [{ file: "note.txt", count: 2 }] });
      expect(mergeStaleReading).toMatchObject({ ok: false, code: "MERGE_GATE_REFUSED" });
      expect(mergeGreen).toMatchObject({
        ok: true,
        output: { merged: true, sha: ghState.prHead },
      });
      expect(ghState.mergeCalls).toBe(1);
      expect(ghState.authorizedRequests).toBeGreaterThanOrEqual(4);

      const replayed = await runTelar(bin, ["replay"], consumerDir, env);
      expect(replayed.status, replayed.stderr).toBe(0);
      expect(replayed.stdout).toContain("REPLAY_OK");
    } finally {
      rmSync(dir, { recursive: true, force: true });
      await server.close();
    }
  });
});
