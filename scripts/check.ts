import { spawn } from "node:child_process";
import { once } from "node:events";

const goalMs = 60_000;

async function just(args: string[]): Promise<number> {
  const child = spawn("just", args, { stdio: "inherit" });
  const stop = () => child.kill("SIGTERM");
  process.once("SIGTERM", stop);
  const result: unknown[] = await once(child, "close").finally(() => process.off("SIGTERM", stop));
  return typeof result[0] === "number" ? result[0] : 1;
}

export async function run(
  steps: string[][],
  execute: typeof just = just,
  now: () => number = () => performance.now(),
): Promise<number> {
  if (!steps.length || steps.some(([name]) => !name || name === "check"))
    throw new Error("Specify a non-recursive just recipe.");
  const start = now();
  const timings: string[] = [];
  let active = "";
  let reported = false;
  const notice = () => {
    if (reported) return;
    reported = true;
    const prefix =
      process.env["GITHUB_ACTIONS"] === "true"
        ? "::notice title=Optimization required::"
        : "[notice] Optimization required. ";
    const scope = steps.length > 1 ? "just check" : active;
    console.error(
      prefix +
        `${scope} reached ${goalMs / 1000}s while running ${active}. Every edit waits for this check. Run just test --plan and time ${active}. Trace repeated setup and waits. Keep coverage and compare the same scope before and after.`,
    );
  };
  const timer = setTimeout(notice, goalMs);
  try {
    for (const args of steps) {
      active = "just " + args.join(" ");
      const before = now();
      const code = await execute(args);
      const end = now();
      timings.push(`${active} ${((end - before) / 1000).toFixed(2)}s`);
      if (end - start >= goalMs) notice();
      if (code !== 0) return code;
    }
    return 0;
  } finally {
    clearTimeout(timer);
    console.error(`[check] ${timings.join(", ")} (total ${((now() - start) / 1000).toFixed(2)}s)`);
  }
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const steps = args[0] === "--local" ? args.slice(1).map((name) => [name]) : [args];
  process.exitCode = await run(steps);
}
