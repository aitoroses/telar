import { spawnSync } from "node:child_process";
import { readdirSync } from "node:fs";

// Keep hidden, untracked and generated manifests. Read directory entry types
// without asking for metadata on each build artifact.
function manifests(dir: string, files: string[]): void {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = dir + "/" + entry.name;
    if (entry.name.endsWith(".toml")) files.push(path);
    if (entry.isDirectory()) manifests(path, files);
  }
}

const files: string[] = [];
manifests(".", files);
// Taplo treats arguments as globs. Use its own discovery for unusual paths
// or when a large checkout exceeds the system's argument limit.
const check = (args: string[]) => spawnSync("taplo", ["check", ...args], { stdio: "inherit" });
const literal = files.every((file) => !/[^a-zA-Z0-9_./ -]/.test(file));
let result = check(literal ? ["--", ...files] : []);
if (result.error && "code" in result.error && result.error.code === "E2BIG") result = check([]);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
