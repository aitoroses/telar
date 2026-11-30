#!/usr/bin/env node
import { writeFile } from "node:fs/promises";
import { argv, exit, stderr, stdout } from "node:process";
import { buildModule } from "./build.js";

const USAGE = "usage: telar-module <entry> [--out <file>]";

async function main(args: readonly string[]): Promise<number> {
  const [entry, flag, out, ...rest] = args;
  const outValid = flag === undefined || (flag === "--out" && out !== undefined);
  if (entry === undefined || entry.startsWith("-") || !outValid || rest.length > 0) {
    stderr.write(`${USAGE}\n`);
    return 2;
  }
  try {
    const code = await buildModule(entry);
    if (out === undefined) {
      stdout.write(code);
    } else {
      await writeFile(out, code);
    }
    return 0;
  } catch (error) {
    stderr.write(`telar-module: ${error instanceof Error ? error.message : String(error)}\n`);
    return 1;
  }
}

exit(await main(argv.slice(2)));
