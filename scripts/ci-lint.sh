#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
dir="${1:-$repo_root/.github/workflows}"
config="${2:-$repo_root/release-please-config.json}"

shopt -s nullglob
wf_files=("$dir"/*.yml "$dir"/*.yaml)
shopt -u nullglob

callee="$dir/release-pr.yml"
if [ ! -e "$callee" ] && [ -e "$repo_root/.github/workflows/release-pr.yml" ]; then
  callee="$repo_root/.github/workflows/release-pr.yml"
fi

parse_files=("${wf_files[@]}")
if [ -e "$callee" ]; then
  found_callee=0
  for f in "${wf_files[@]}"; do
    if [ "$f" = "$callee" ]; then found_callee=1; break; fi
  done
  if [ "$found_callee" -eq 0 ]; then
    parse_files+=("$callee")
  fi
fi

if [ "${#parse_files[@]}" -gt 0 ]; then
  wf_ndjson="$(yq -o=json -I=0 '{"file": filename, "doc": .}' "${parse_files[@]}")"
else
  wf_ndjson=""
fi

WF_NDJSON="$wf_ndjson" REPO_ROOT="$repo_root" WF_DIR="$dir" CONFIG_PATH="$config" CALLEE_PATH="$callee" node --input-type=module <<'NODE'
import fs from "node:fs";
import path from "node:path";

const repoRoot = process.env.REPO_ROOT;
const wfDir = process.env.WF_DIR;
const configPath = process.env.CONFIG_PATH;
const calleePath = process.env.CALLEE_PATH;
const parsed = {};
for (const line of (process.env.WF_NDJSON || "").split("\n")) {
  const trimmed = line.trim();
  if (!trimmed) continue;
  const row = JSON.parse(trimmed);
  parsed[row.file] = row.doc;
}

const mainBySha = "github.ref == 'refs/heads/main' && github.sha";
const shared =
  "the shared release workflow aitoroses/telar/.github/workflows/release-pr.yml (./.github/workflows/release-pr.yml in telar)";
const releaseGroup = "release-${{ github.ref }}";
const mergeStepIf =
  "github.event_name == 'push' || github.event_name == 'schedule' || github.event_name == 'workflow_run'";
const releasePrIf =
  "${{ !steps.pending.outputs.commit && (steps.gate.outputs.go == 'true' || github.event_name == 'schedule' || github.event_name == 'workflow_run') }}";
const sameRepo = "github.event.workflow_run.head_repository.full_name == github.repository";
const callsShared = (j) =>
  isPlainObj(j) && /(^|\/)\.github\/workflows\/release-pr\.yml(@|$)/.test(String(j.uses ?? ""));

let failed = 0;
function fail(who, msg) {
  process.stderr.write(`${who}: ${msg}\n`);
  failed = 1;
}

function relName(file) {
  const prefix = repoRoot.endsWith("/") ? repoRoot : `${repoRoot}/`;
  return file.startsWith(prefix) ? file.slice(prefix.length) : file;
}

function isPlainObj(v) {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

function triggersOf(doc) {
  const on = doc?.on;
  if (typeof on === "string") return [on];
  if (Array.isArray(on)) return on.map(String);
  if (isPlainObj(on)) return Object.keys(on);
  return [];
}

function everyPullRequest(doc) {
  const on = doc?.on;
  if (typeof on === "string") return on === "pull_request";
  if (Array.isArray(on)) return on.includes("pull_request");
  if (isPlainObj(on) && Object.prototype.hasOwnProperty.call(on, "pull_request")) {
    const pr = on.pull_request;
    if (!isPlainObj(pr)) return true;
    return !["paths", "paths-ignore", "branches", "branches-ignore"].some((k) =>
      Object.prototype.hasOwnProperty.call(pr, k),
    );
  }
  return false;
}

function groupOf(doc) {
  const c = doc?.concurrency;
  if (typeof c === "string") return c;
  if (isPlainObj(c) && typeof c.group === "string") return c.group;
  return "";
}

function checkReleaseGroup(doc, name) {
  const group = groupOf(doc);
  if (group !== releaseGroup) {
    fail(
      name,
      `release-please opens release PRs, so serialize every run on main that can open or merge one: concurrency.group: ${releaseGroup} exactly (now: ${group})`,
    );
  }
}

const wfFiles = Object.keys(parsed)
  .filter((f) => path.dirname(f) === wfDir && /\.(yml|yaml)$/.test(f))
  .sort();

const releasePrSteps = [];
const releaseCallers = [];
const prOpeners = [];

for (const file of wfFiles) {
  const doc = parsed[file] || {};
  const name = relName(file);
  const raw = fs.readFileSync(file, "utf8");
  const baseName = path.basename(name);
  const triggers = triggersOf(doc);
  const isEveryPr = everyPullRequest(doc);
  const jobs = isPlainObj(doc.jobs) ? doc.jobs : {};

  if (triggers.includes("push")) {
    const pushObj = isPlainObj(doc.on?.push) ? doc.on.push : {};
    const filtered = {};
    for (const [k, v] of Object.entries(pushObj)) {
      if (k !== "paths" && k !== "paths-ignore") filtered[k] = v;
    }
    if (JSON.stringify(filtered) !== '{"branches":["main"]}') {
      fail(
        name,
        "push triggers only on main (on.push.branches: [main]); a branch is checked by its pull_request run",
      );
    }
  }
  if (triggers.includes("push") || triggers.includes("pull_request")) {
    const group = groupOf(doc);
    const cancel = isPlainObj(doc.concurrency) ? doc.concurrency["cancel-in-progress"] : undefined;
    if (!group) {
      fail(name, "add concurrency, so a superseded branch run is cancelled");
    } else if (cancel === true && !group.includes(mainBySha)) {
      fail(
        name,
        `concurrency cancels main runs: key main by commit, group: ci-\${{ ${mainBySha} || github.ref }}`,
      );
    }
  }

  for (const [jobKey, jobVal] of Object.entries(jobs)) {
    if (!isPlainObj(jobVal)) continue;
    const steps = Array.isArray(jobVal.steps) ? jobVal.steps : [];

    if (!Object.prototype.hasOwnProperty.call(jobVal, "uses")) {
      const jt = jobVal["timeout-minutes"];
      const jtValid = typeof jt === "number" && Number.isInteger(jt) && jt >= 0;
      if (!jtValid) {
        fail(
          name,
          `job ${jobKey}: set timeout-minutes, so a hung job cannot run for hours (now: ${jt ?? "none"})`,
        );
      } else if (isEveryPr && jt > 10) {
        fail(
          name,
          `job ${jobKey}: runs on every pull request, so set timeout-minutes to at most 10 (now: ${jt})`,
        );
      }

      if (isEveryPr && jtValid) {
        const isCompatJob =
          /compat|integration|check-guild/i.test(jobKey) ||
          /compat|integration|check-guild/i.test(String(jobVal.name ?? "")) ||
          steps.some(
            (s) =>
              isPlainObj(s) &&
              (s.id === "compat" || /check-installation-compat\.sh/.test(String(s.run ?? ""))),
          );
        if (isCompatJob) {
          const runSteps = steps.filter((s) => isPlainObj(s) && String(s.run ?? "") !== "");
          const entries =
            runSteps.length > 0
              ? runSteps.map((s) => [s.name ?? s.id ?? "unnamed", s["timeout-minutes"]])
              : [["<no timed execution step>", undefined]];
          for (const [stepName, st] of entries) {
            const stValid = typeof st === "number" && Number.isInteger(st);
            if (!stValid || st < 1 || st >= jt) {
              fail(
                name,
                `job ${jobKey}: step '${stepName}' runs a per-PR compat/integration check, so set step timeout-minutes strictly below job timeout-minutes ${jt} (now: ${st ?? "none"})`,
              );
            }
          }
        }
      }
    }

    if (
      steps.some(
        (s) =>
          isPlainObj(s) &&
          /^jdx\/mise-action@/.test(String(s.uses ?? "")) &&
          String(s.with?.install_args ?? "") === "",
      )
    ) {
      fail(name, `job ${jobKey}: give jdx/mise-action install_args with only the tools its recipe uses`);
    }

    if (isEveryPr) {
      const buildsRust = steps.some(
        (s) =>
          isPlainObj(s) &&
          (/^dtolnay\/rust-toolchain@/.test(String(s.uses ?? "")) ||
            /\b(cargo|rustup)\b/.test(String(s.run ?? ""))),
      );
      if (buildsRust) {
        const hasAffected = steps.some((s) => isPlainObj(s) && s.id === "affected");
        const hasDocsOnly = steps.some((s) => isPlainObj(s) && s.name === "docs only");
        if (!hasAffected || !hasDocsOnly) {
          fail(
            name,
            `job ${jobKey}: builds Rust, so add a step id: affected and a step named 'docs only', so a docs-only change skips it`,
          );
        }
      }
    }
  }

  const allSteps = Object.values(jobs).flatMap((j) =>
    isPlainObj(j) && Array.isArray(j.steps) ? j.steps.filter(isPlainObj) : [],
  );

  for (const s of allSteps) {
    if (
      String(s.uses ?? "").startsWith("googleapis/release-please-action@") &&
      String(s.with?.["skip-github-pull-request"] ?? "") !== "true"
    ) {
      releasePrSteps.push(name);
      const hasWfCall =
        isPlainObj(doc.on) && Object.prototype.hasOwnProperty.call(doc.on, "workflow_call");
      if (!hasWfCall) checkReleaseGroup(doc, name);
      const cond = String(s.if ?? "");
      if (cond !== releasePrIf) {
        fail(
          name,
          `release-please must not open a release PR while a merged one is untagged: its if is exactly ${releasePrIf} (now: ${cond})`,
        );
      }
      const withKeys = isPlainObj(s.with) ? Object.keys(s.with) : [];
      for (const k of ["target-branch", "config-file", "manifest-file", "release-as"]) {
        if (withKeys.includes(k)) {
          fail(
            name,
            `drop ${k} from the release-please step that opens release PRs, so it uses the one canonical branch and the manifest's version`,
          );
        }
      }
    }
  }

  if (
    baseName !== "release-pr.yml" &&
    allSteps.some((s) => String(s.uses ?? "").startsWith("googleapis/release-please-action@"))
  ) {
    fail(name, `runs release-please itself; releases go through ${shared}, called from release.yml`);
  }
  if (Object.values(jobs).some(callsShared)) {
    releaseCallers.push(name);
    checkReleaseGroup(doc, name);
  }
  if (triggers.includes("workflow_run")) {
    const wr = isPlainObj(doc.on?.workflow_run) ? doc.on.workflow_run : {};
    const unguarded = Object.values(jobs).some(
      (j) =>
        isPlainObj(j) && (!j.needs || callsShared(j)) && !String(j.if ?? "").includes(sameRepo),
    );
    const fetches = allSteps.some(
      (s) =>
        /gh[ \t]+run[ \t]+download/.test(String(s.run ?? "")) ||
        (/^actions\/(checkout|download-artifact)@/.test(String(s.uses ?? "")) &&
          /workflow_run|"run-id"/.test(JSON.stringify(s.with ?? {}))),
    );
    if (
      !Object.values(jobs).some(callsShared) ||
      JSON.stringify(wr.workflows) !== '["ci"]' ||
      JSON.stringify(wr.types) !== '["completed"]' ||
      unguarded ||
      fetches
    ) {
      fail(
        name,
        `on.workflow_run belongs only to a caller of ${shared}, with workflows: [ci] and types: [completed], ${sameRepo} in the if of every job without needs and of the caller, and no checkout or artifact download from the triggering run`,
      );
    }
  }
  if (allSteps.some((s) => /gh pr create/.test(String(s.run ?? "")))) {
    prOpeners.push(name);
  }
  if (allSteps.some((s) => /create-github-app-token/.test(String(s.uses ?? "")))) {
    fail(name, `uses a GitHub App token; workflows use only GITHUB_TOKEN, as ${shared} does`);
  }

  const secretMatches = [...new Set(raw.match(/secrets(\.[A-Za-z_][A-Za-z0-9_-]*|\[)/g) || [])]
    .filter((m) => m !== "secrets.GITHUB_TOKEN")
    .sort();
  const hasJobSecrets = Object.values(jobs).some(
    (j) => isPlainObj(j) && Object.prototype.hasOwnProperty.call(j, "secrets"),
  );
  if (secretMatches.length > 0 || hasJobSecrets) {
    fail(
      name,
      `reads a secret other than GITHUB_TOKEN (${secretMatches.join(",") || "secrets:"}); workflows use only GITHUB_TOKEN, as ${shared} does`,
    );
  }

  for (const s of allSteps) {
    const run = String(s.run ?? "");
    if (/gh pr create/.test(run) && !(/auto\//.test(run) && /gh workflow run ci\.yml/.test(run))) {
      fail(
        name,
        `step '${s.name ?? s.id ?? "unnamed"}' opens a PR, so push it to a branch under auto/ and dispatch gh workflow run ci.yml on it; ${shared} merges it on that green run`,
      );
    }
  }

  if (baseName === "release-pr.yml" || baseName === "release.yml") {
    const searchRe =
      /gh[ \t]+pr[ \t]+(list|ls)[^\n;]*[ \t](((--state|-s)(=|[ \t]+)['"]?merged\b)|((--label|-l)(=|[ \t]+)))/;
    for (const s of allSteps) {
      const normalized = String(s.run ?? "").replace(/\\\n/g, " ");
      if (searchRe.test(normalized)) {
        fail(
          name,
          `step '${s.name ?? s.id ?? "unnamed"}' uses Search-backed gh pr list (--state merged or --label); query strongly-consistent REST repos/$GITHUB_REPOSITORY/pulls instead (as ${shared} does)`,
        );
      }
    }
  }
}

const ciFile = path.join(wfDir, "ci.yml");
const sharedFile = path.join(wfDir, "release-pr.yml");
const releaseFile = path.join(wfDir, "release.yml");
const hasCi = Object.prototype.hasOwnProperty.call(parsed, ciFile);
const hasShared = Object.prototype.hasOwnProperty.call(parsed, sharedFile);
const hasRelease = Object.prototype.hasOwnProperty.call(parsed, releaseFile);

if (hasShared) {
  const sDoc = parsed[sharedFile] || {};
  const sJobs = isPlainObj(sDoc.jobs) ? sDoc.jobs : {};
  const sAllSteps = Object.values(sJobs).flatMap((j) =>
    isPlainObj(j) && Array.isArray(j.steps) ? j.steps.filter(isPlainObj) : [],
  );

  const okMergeStep = Object.values(sJobs).flatMap((j) =>
    isPlainObj(j) && !Object.prototype.hasOwnProperty.call(j, "if") && Array.isArray(j.steps)
      ? j.steps.filter(
          (s) =>
            isPlainObj(s) &&
            s.name === "Merge green workflow-opened PRs" &&
            s.if === mergeStepIf &&
            /gh pr merge/.test(String(s.run ?? "")) &&
            /auto\//.test(String(s.run ?? "")) &&
            /--event workflow_dispatch/.test(String(s.run ?? "")) &&
            /gh workflow run ci\.yml --repo "\$GITHUB_REPOSITORY" --ref main/.test(String(s.run ?? "")),
        )
      : [],
  );
  if (okMergeStep.length !== 1) {
    fail(
      relName(sharedFile),
      `keep one step 'Merge green workflow-opened PRs', in a job with no if, with its if exactly ${mergeStepIf}, that merges auto/ PRs on a green workflow_dispatch ci.yml run of their head and then dispatches ci.yml on main; workflow-opened PRs have no other merge path`,
    );
  }

  const inputs = sDoc.on?.workflow_call?.inputs;
  const mergeGuard = sAllSteps.filter(
    (s) =>
      s.id === "merge" &&
      String(s.env?.MAJOR_COMPAT ?? "") === "${{ inputs.major_compat }}" &&
      String(s.env?.MAJOR_COMPAT_SHA ?? "") === "${{ inputs.major_compat_sha }}" &&
      /\.release-please-manifest\.json/.test(String(s.run ?? "")) &&
      /MAJOR_COMPAT/.test(String(s.run ?? "")) &&
      /MAJOR_COMPAT_SHA/.test(String(s.run ?? "")) &&
      /parents\[0\]\.sha/.test(String(s.run ?? "")),
  );
  const dispatchHeadGuard = sAllSteps.filter(
    (s) =>
      (s.id === "dispatch" || s.id === "head") &&
      String(s.env?.MAJOR_COMPAT ?? "") === "${{ inputs.major_compat }}" &&
      String(s.env?.MAJOR_COMPAT_SHA ?? "") === "${{ inputs.major_compat_sha }}" &&
      /\.release-please-manifest\.json/.test(String(s.run ?? "")) &&
      /MAJOR_COMPAT/.test(String(s.run ?? "")) &&
      /MAJOR_COMPAT_SHA/.test(String(s.run ?? "")),
  );
  if (
    !(
      inputs?.major_compat?.type === "boolean" &&
      inputs?.major_compat?.default === true &&
      inputs?.major_compat_sha?.type === "string" &&
      mergeGuard.length === 1 &&
      dispatchHeadGuard.length === 2
    )
  ) {
    fail(
      relName(sharedFile),
      "guard major release PRs and cuts in steps.merge, steps.dispatch, and steps.head with workflow_call inputs major_compat (default true) and major_compat_sha, pinning MAJOR_COMPAT_SHA to the cut commit",
    );
  }

  const titleStatusOk = Object.values(sJobs).flatMap((j) =>
    isPlainObj(j) && String(j.permissions?.statuses ?? "") === "write" && Array.isArray(j.steps)
      ? j.steps.filter(
          (s) =>
            isPlainObj(s) &&
            s.id === "merge" &&
            String(s.env?.RUN_URL ?? "") !== "" &&
            /--json headRefOid,title/.test(String(s.run ?? "")) &&
            /repos\/\$GITHUB_REPOSITORY\/statuses\/\$head/.test(String(s.run ?? "")) &&
            /context="?pr-title"?/.test(String(s.run ?? "")) &&
            /state=success/.test(String(s.run ?? "")) &&
            /state=failure/.test(String(s.run ?? "")),
        )
      : [],
  );
  if (titleStatusOk.length !== 1) {
    fail(
      relName(sharedFile),
      "re-read headRefOid and title in steps.merge with statuses: write and post fail-closed pr-title commit status (state=success and state=failure) on head before merging",
    );
  }
}

if (hasShared && hasRelease) {
  const rDoc = parsed[releaseFile] || {};
  const rJobs = isPlainObj(rDoc.jobs) ? Object.values(rDoc.jobs).filter(isPlainObj) : [];
  const callers = rJobs.filter(callsShared);
  const badWith = callers.some((j) => {
    const w = isPlainObj(j.with) ? j.with : {};
    return !(
      Object.prototype.hasOwnProperty.call(w, "major_compat") &&
      Object.prototype.hasOwnProperty.call(w, "major_compat_sha") &&
      /needs\.check-guild\.result == 'success'/.test(String(w.major_compat)) &&
      /needs\.check-guild\.outputs\.sha/.test(String(w.major_compat_sha))
    );
  });
  if (badWith) {
    fail(
      relName(releaseFile),
      `pass major_compat (requiring needs.check-guild.result == 'success') and major_compat_sha to ${shared} so major releases pin the assessed commit`,
    );
  }
  const badIf = callers.some((j) => {
    const cond = String(j.if ?? "");
    return !(
      /always\(\)/.test(cond) &&
      /needs\.check-guild\.result != 'cancelled'/.test(cond) &&
      !/needs\.check-guild\.result == 'success'/.test(cond)
    );
  });
  if (badIf) {
    fail(
      relName(releaseFile),
      "keep jobs.release running when check-guild fails (always() and needs.check-guild.result != 'cancelled') so a failed compat check never stalls minor/patch or auto/ merges",
    );
  }
}

if (fs.existsSync(path.join(repoRoot, "scripts/check-installation-compat.sh")) && hasShared) {
  const cDoc = hasCi ? parsed[ciFile] || {} : null;
  const cg = cDoc && isPlainObj(cDoc.jobs) ? cDoc.jobs["check-guild"] : null;
  const cgSteps = isPlainObj(cg) && Array.isArray(cg.steps) ? cg.steps.filter(isPlainObj) : [];
  const okCg =
    isPlainObj(cg) &&
    String(cg.name ?? "check-guild") === "check-guild" &&
    !Object.prototype.hasOwnProperty.call(cg, "if") &&
    !Object.prototype.hasOwnProperty.call(cg, "continue-on-error") &&
    cgSteps.some(
      (s) =>
        /scripts\/check-installation-compat\.sh/.test(String(s.run ?? "")) &&
        /--github[ \t]+aitoroses\/telar-guild/.test(String(s.run ?? "")) &&
        String(s.if ?? "") === "steps.affected.outputs.code == 'true'" &&
        !Object.prototype.hasOwnProperty.call(s, "continue-on-error"),
    );
  if (!hasCi || !okCg) {
    fail(
      relName(ciFile),
      "keep job check-guild in ci.yml named check-guild running scripts/check-installation-compat.sh against --github aitoroses/telar-guild with if steps.affected.outputs.code == 'true' and no continue-on-error",
    );
  }

  if (hasCi) {
    const topPerms = isPlainObj(cDoc.permissions) ? cDoc.permissions : {};
    const otherStatusPerms = Object.entries(isPlainObj(cDoc.jobs) ? cDoc.jobs : {}).some(
      ([k, v]) =>
        k !== "check-guild" &&
        isPlainObj(v) &&
        isPlainObj(v.permissions) &&
        Object.prototype.hasOwnProperty.call(v.permissions, "statuses"),
    );
    const compatSteps = cgSteps.filter(
      (s) => s.id === "compat" && /scripts\/check-installation-compat\.sh/.test(String(s.run ?? "")),
    );
    const statusSteps = cgSteps.filter(
      (s) =>
        /always\(\)/.test(String(s.if ?? "")) &&
        /github\.event_name == 'workflow_dispatch'/.test(String(s.if ?? "")) &&
        /!cancelled\(\)/.test(String(s.if ?? "")) &&
        !Object.prototype.hasOwnProperty.call(s, "continue-on-error") &&
        String(s.env?.GH_TOKEN ?? "") === "${{ github.token }}" &&
        String(s.env?.SHA ?? "") === "${{ github.sha }}" &&
        String(s.env?.COMPAT ?? "") === "${{ steps.compat.outcome }}" &&
        /repos\/\$GITHUB_REPOSITORY\/statuses\/\$SHA/.test(String(s.run ?? "")) &&
        /context="?check-guild"?/.test(String(s.run ?? "")) &&
        /state=failure/.test(String(s.run ?? "")),
    );
    if (
      !(
        !Object.prototype.hasOwnProperty.call(topPerms, "statuses") &&
        isPlainObj(cg) &&
        String(cg.permissions?.statuses ?? "") === "write" &&
        !otherStatusPerms &&
        compatSteps.length === 1 &&
        statusSteps.length === 1
      )
    ) {
      fail(
        relName(ciFile),
        "give only job check-guild permissions.statuses: write and report fail-closed commit status context check-guild on workflow_dispatch",
      );
    }
  }

  const sDoc = parsed[sharedFile] || {};
  const sAllSteps = Object.values(isPlainObj(sDoc.jobs) ? sDoc.jobs : {}).flatMap((j) =>
    isPlainObj(j) && Array.isArray(j.steps) ? j.steps.filter(isPlainObj) : [],
  );
  const okMergeCg = sAllSteps.filter((s) => {
    const r = String(s.run ?? "");
    return (
      s.id === "merge" &&
      (/gh run list[^\n]*--workflow ci\.yml[^\n]*--event workflow_dispatch/.test(r) ||
        /gh run list[^\n]*--event workflow_dispatch[^\n]*--workflow ci\.yml/.test(r)) &&
      /repos\/\$GITHUB_REPOSITORY\/commits\/\$head\/status/.test(r) &&
      /context == "check-guild"/.test(r)
    );
  });
  if (okMergeCg.length !== 1) {
    fail(
      relName(sharedFile),
      "filter ci.yml runs in steps.merge with --event workflow_dispatch and require check-guild commit status on head before merging",
    );
  }

  for (const wf of wfFiles) {
    if (wf === ciFile) continue;
    const wJobs = isPlainObj(parsed[wf]?.jobs) ? parsed[wf].jobs : {};
    if (
      Object.entries(wJobs).some(
        ([k, v]) => isPlainObj(v) && String(v.name ?? k) === "check-guild",
      )
    ) {
      fail(
        relName(wf),
        "only ci.yml may publish check name check-guild; give this job a distinct name (such as release-check-guild)",
      );
    }
  }
}

if (prOpeners.length > 0 && releaseCallers.length === 0) {
  fail(
    prOpeners.join(" "),
    `opens a PR, but no workflow calls ${shared}, which merges it; call it from release.yml`,
  );
}

if (prOpeners.length > 0 || releaseCallers.length > 0) {
  const cOn = hasCi ? parsed[ciFile]?.on : undefined;
  const hasDispatch =
    cOn === "workflow_dispatch" ||
    (Array.isArray(cOn) && cOn.includes("workflow_dispatch")) ||
    (isPlainObj(cOn) && Object.prototype.hasOwnProperty.call(cOn, "workflow_dispatch"));
  if (!hasCi || !hasDispatch) {
    fail(
      relName(ciFile),
      `add on.workflow_dispatch: workflow-opened PRs and main after their merge get CI only by gh workflow run ci.yml, which ${shared} and the PR opener run`,
    );
  }
}

const rank = (v) => (v === "write" ? 2 : v === "read" ? 1 : 0);
const permName = (r) => (r === 2 ? "write" : "read");
const grant = (p, k) => {
  if (p === "write-all") return 2;
  if (p === "read-all") return 1;
  if (isPlainObj(p)) return rank(p[k] ?? "none");
  return 0;
};

if (releaseCallers.length > 0 && calleePath && Object.prototype.hasOwnProperty.call(parsed, calleePath)) {
  const calleeDoc = parsed[calleePath] || {};
  const top = isPlainObj(calleeDoc.permissions) ? calleeDoc.permissions : {};
  const needed = {};
  for (const j of Object.values(isPlainObj(calleeDoc.jobs) ? calleeDoc.jobs : {})) {
    if (!isPlainObj(j)) continue;
    const p = isPlainObj(j.permissions) ? j.permissions : top;
    for (const [k, v] of Object.entries(p)) {
      const r = rank(v);
      if (r > (needed[k] ?? 0)) needed[k] = r;
    }
  }
  for (const callerName of releaseCallers) {
    const callerFile = path.join(wfDir, path.basename(callerName));
    const callerDoc = parsed[callerFile] || {};
    const cTop = callerDoc.permissions;
    for (const [jk, jv] of Object.entries(isPlainObj(callerDoc.jobs) ? callerDoc.jobs : {})) {
      if (!callsShared(jv)) continue;
      const p = jv.permissions ?? cTop ?? {};
      const miss = Object.entries(needed)
        .filter(([k, r]) => grant(p, k) < r)
        .map(([k, r]) => `${k}: ${permName(r)}`);
      if (miss.length > 0) {
        fail(
          callerName,
          `job ${jk} calls ${shared} without granting required permissions (${miss.join(", ")}); reusable workflows cannot elevate caller permissions`,
        );
      }
    }
  }
}

if (releasePrSteps.length > 1) {
  fail(
    releasePrSteps.join(" "),
    `release-please opens release PRs in ${releasePrSteps.length} steps; keep one and give the others skip-github-pull-request: true`,
  );
}

const cfg = JSON.parse(fs.readFileSync(configPath, "utf8"));
const pkgKeys = isPlainObj(cfg.packages) ? Object.keys(cfg.packages) : [];
const dotPkg = isPlainObj(cfg.packages?.["."]) ? cfg.packages["."] : {};
const forbiddenCfgKeys = [
  "component",
  "release-as",
  "separate-pull-requests",
  "group-pull-request-title-pattern",
];
if (
  !(
    pkgKeys.length === 1 &&
    pkgKeys[0] === "." &&
    dotPkg["package-name"] === "telar" &&
    !forbiddenCfgKeys.some(
      (k) =>
        Object.prototype.hasOwnProperty.call(cfg, k) ||
        Object.prototype.hasOwnProperty.call(dotPkg, k),
    )
  )
) {
  fail(
    "release-please-config.json",
    'keep one package "." named telar with no component, release-as, separate-pull-requests or group-pull-request-title-pattern, so release PRs use one branch and never force a version',
  );
}
if (cfg["bump-minor-pre-major"] !== true) {
  fail(
    "release-please-config.json",
    'set "bump-minor-pre-major": true, so a breaking commit on 0.x proposes a minor',
  );
}
const rpDefaultSections = ["feat", "fix", "perf", "revert"]
  .map((type) => ({ type }))
  .concat(["chore", "docs", "style", "refactor", "test", "build", "ci"].map((type) => ({ type, hidden: true })));
const sections = cfg["changelog-sections"] ?? rpDefaultSections;
const visible = (Array.isArray(sections) ? sections : []).filter((s) => isPlainObj(s) && !s.hidden);
const releasable = visible.map((s) => s.type).sort().join(",");
if (releasable !== "feat,fix,perf,refactor,revert" || !visible.some((s) => s.type === "refactor" && s.section === "Refactoring")) {
  fail(
    "release-please-config.json",
    `keep the releasable types: refactor visible as section Refactoring beside feat, fix, perf and revert, and chore, docs, style, test, build and ci hidden in changelog-sections, so a refactor releases as a patch and docs or chore never release alone (now visible: ${releasable || "none"})`,
  );
}

if (failed !== 0) process.exit(1);
console.log(`ci-lint: ${wfFiles.length} workflows hold the CI shape`);
NODE
