import type { Readings } from "../evidence.js";
import { RunnerError, defineRunner, type Runner } from "../runner.js";
import type { StandardSchema } from "../standard-schema.js";

export const CLAUDE_CODE_RUNNER_ID = "telar.std/runner/claude-code/1";
export type ClaudeCodeRunnerId = typeof CLAUDE_CODE_RUNNER_ID;
export interface ClaudeCodeRunnerOptions {
  readonly model?: string | undefined;
  readonly effort?: string | undefined;
}

const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const optStr = (o: Readonly<Record<string, unknown>>, k: string): string | undefined =>
  typeof o[k] === "string" && o[k].length > 0 ? o[k] : undefined;
const optNum = (o: Readonly<Record<string, unknown>>, k: string): number | undefined =>
  typeof o[k] === "number" && Number.isFinite(o[k]) ? o[k] : undefined;

const claudeCodeOptionsSchema: StandardSchema<ClaudeCodeRunnerOptions> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate(raw) {
      if (raw === undefined) return { value: {} };
      if (!isRec(raw)) return { issues: [{ message: "options must be an object" }] };
      const out: { model?: string; effort?: string } = {};
      for (const [k, v] of Object.entries(raw)) {
        if (k !== "model" && k !== "effort") {
          return {
            issues: [
              { path: [k], message: `unknown option ${JSON.stringify(k)}; allowed: model, effort` },
            ],
          };
        }
        if (typeof v !== "string" || v.trim().length === 0)
          return { issues: [{ path: [k], message: "must be a non-empty string" }] };
        out[k] = v;
      }
      return { value: out };
    },
  },
};

const USAGE_KEYS: readonly (readonly [string, string])[] = [
  ["input_tokens", "tokens.input"],
  ["output_tokens", "tokens.output"],
  ["cache_read_input_tokens", "tokens.cacheRead"],
  ["cache_creation_input_tokens", "tokens.cacheWrite"],
];

function parseOutput(stdout: string): Readonly<Record<string, unknown>> {
  const trimmed = stdout.trim();
  if (!trimmed) return {};
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (isRec(parsed)) return parsed;
  } catch (err) {
    throw new RunnerError("RUNNER_ERROR", `invalid claude JSON output: ${String(err)}`);
  }
  throw new RunnerError("RUNNER_ERROR", "claude JSON output must be an object");
}

function extractReadings(parsed: Readonly<Record<string, unknown>>): Readings {
  const out: Record<string, number> = {};
  const put = (k: string, v: number | undefined) => {
    if (v !== undefined) out[k] = v;
  };
  put("usd", optNum(parsed, "total_cost_usd"));
  const usage = parsed["usage"];
  if (isRec(usage)) for (const [s, d] of USAGE_KEYS) put(d, optNum(usage, s));
  return out;
}

/** std's Claude Code runner, built on `defineRunner` and `powers.process`. */
export const claudeCodeRunner: Runner<typeof CLAUDE_CODE_RUNNER_ID, ClaudeCodeRunnerOptions> =
  defineRunner({
    id: CLAUDE_CODE_RUNNER_ID,
    options: claudeCodeOptionsSchema,
    wake({ seat, prompt, ref, options }, powers) {
      const args = ["-p", prompt, "--output-format", "json"];
      if (ref !== undefined) args.push("--resume", ref);
      if (options.model !== undefined) args.push("--model", options.model);
      if (options.effort !== undefined) args.push("--effort", options.effort);
      const out = powers.process({
        executable: "claude",
        args,
        env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` },
      });
      if (out.exitCode !== 0) {
        throw new RunnerError(
          "RUNNER_ERROR",
          `claude turn failed (exit ${String(out.exitCode)}): ${out.stderr.trim()}`,
        );
      }
      const parsed = parseOutput(out.stdout);
      const runnerRef = optStr(parsed, "session_id") ?? ref ?? `claude:${seat.seat}`;
      const model = optStr(parsed, "model") ?? options.model;
      const holder: Record<string, string> = {
        runner: "claude-code",
        runtime: "claude-code",
        ...(model ? { model } : {}),
        ...(options.effort ? { effort: options.effort } : {}),
      };
      const id = optStr(parsed, "uuid") ?? `${runnerRef}:${out.startedAt}`;
      const readings = extractReadings(parsed);
      const evidence = Object.keys(readings).length > 0 ? { readings } : undefined;
      const rawResult = optStr(parsed, "result")?.trim();
      const lastReply = rawResult !== undefined && rawResult.length > 0 ? rawResult : undefined;
      return {
        ref: runnerRef,
        state: "idle",
        holder,
        work: [
          {
            id,
            startedAt: out.startedAt,
            endedAt: out.endedAt,
            ...(evidence !== undefined ? { evidence } : {}),
          },
        ],
        ...(lastReply !== undefined ? { lastReply } : {}),
      };
    },
    poll: ({ ref }) => ({ ref, state: "idle" }),
    end: () => {},
  });
