import {
  RunnerError,
  defineRunner,
  type Runner,
  type RunnerReadings,
  type StandardSchema,
} from "../runner.js";

export const CLAUDE_CODE_RUNNER_ID = "telar.std/runner/claude-code/1";

export type ClaudeCodeRunnerId = typeof CLAUDE_CODE_RUNNER_ID;

export interface ClaudeCodeRunnerOptions {
  readonly model?: string | undefined;
  readonly effort?: string | undefined;
}

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function optNonEmpty(obj: Readonly<Record<string, unknown>>, key: string): string | undefined {
  const val = obj[key];
  return typeof val === "string" && val.length > 0 ? val : undefined;
}

function optFinite(obj: Readonly<Record<string, unknown>>, key: string): number | undefined {
  const val = obj[key];
  return typeof val === "number" && Number.isFinite(val) ? val : undefined;
}

const claudeCodeOptionsSchema: StandardSchema<ClaudeCodeRunnerOptions> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate(raw) {
      if (raw === undefined) return { value: {} };
      if (!isRec(raw)) return { issues: [{ message: "options must be an object" }] };
      const out: { model?: string; effort?: string } = {};
      for (const [key, value] of Object.entries(raw)) {
        if (key !== "model" && key !== "effort") {
          return {
            issues: [
              {
                path: [key],
                message: `unknown option ${JSON.stringify(key)}; allowed options are "model" and "effort"`,
              },
            ],
          };
        }
        if (typeof value !== "string" || value.trim().length === 0) {
          return { issues: [{ path: [key], message: "must be a non-empty string" }] };
        }
        out[key] = value;
      }
      return { value: out };
    },
  },
};

function parseClaudeJson(stdout: string): Readonly<Record<string, unknown>> {
  const trimmed = stdout.trim();
  if (trimmed.length === 0) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch (err) {
    throw new RunnerError("RUNNER_ERROR", `invalid claude JSON output: ${String(err)}`);
  }
  if (!isRec(parsed)) {
    throw new RunnerError("RUNNER_ERROR", "claude JSON output must be an object");
  }
  return parsed;
}

function extractReadings(parsed: Readonly<Record<string, unknown>>): RunnerReadings {
  const readings: Record<string, number> = {};
  const usd = optFinite(parsed, "total_cost_usd");
  if (usd !== undefined) readings["usd"] = usd;
  const durationMs = optFinite(parsed, "duration_ms");
  if (durationMs !== undefined) readings["durationMs"] = durationMs;
  const usage = parsed["usage"];
  if (isRec(usage)) {
    const pairs: readonly (readonly [string, string])[] = [
      ["input_tokens", "tokens.input"],
      ["output_tokens", "tokens.output"],
      ["cache_read_input_tokens", "tokens.cacheRead"],
      ["cache_creation_input_tokens", "tokens.cacheWrite"],
    ];
    for (const [src, dst] of pairs) {
      const val = optFinite(usage, src);
      if (val !== undefined) readings[dst] = val;
    }
  }
  return readings;
}

/**
 * std's Claude Code runner, written on the public SDK and `powers.process`.
 * Synchronous: `wake` runs `claude -p <prompt> --output-format json`, returning `state: "idle"`.
 */
export const claudeCodeRunner: Runner<typeof CLAUDE_CODE_RUNNER_ID, ClaudeCodeRunnerOptions> =
  defineRunner({
    id: CLAUDE_CODE_RUNNER_ID,
    options: claudeCodeOptionsSchema,
    wake({ seat, prompt, ref, options }, powers) {
      const args: string[] = ["-p", prompt, "--output-format", "json"];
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
      const parsed = parseClaudeJson(out.stdout);
      const runnerRef = optNonEmpty(parsed, "session_id") ?? ref ?? `claude:${seat.seat}`;
      const model = optNonEmpty(parsed, "model") ?? options.model;
      const holder: Record<string, string> = { runner: "claude-code", runtime: "claude-code" };
      if (model !== undefined) holder["model"] = model;
      if (options.effort !== undefined) holder["effort"] = options.effort;
      const workId = optNonEmpty(parsed, "uuid") ?? `${runnerRef}:${out.startedAt}`;
      return {
        ref: runnerRef,
        state: "idle",
        holder,
        work: [
          {
            id: workId,
            startedAt: out.startedAt,
            endedAt: out.endedAt,
            readings: extractReadings(parsed),
          },
        ],
      };
    },
    poll({ ref }) {
      return { ref, state: "idle" };
    },
    end() {},
  });
