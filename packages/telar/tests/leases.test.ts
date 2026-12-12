import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import { telarBinary, withScratchDir } from "./telar-bin.js";

const teamInstallation = `
import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step } from "telar/spec";
import { acpRuntime } from "telar/std";
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [worker] });
const task = protocol("task", {
  data: fields({}), states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("done", { from: "open", to: "done", needs: [answer(worker, contract("empty", {}))] })]
});
const runtime = defineRuntime({
  id: "team/runtime/sample/1", modes: ["turn"], cfg: acpRuntime.cfg,
  start: ({profile}) => ({
    transport: "acp", executable: profile.cfg.executable, args: [...(profile.cfg.args ?? []), profile.account]
  }),
  outcome: input => acpRuntime.outcome({...input,profile:{...input.profile,runtime:acpRuntime.id}}),
});
export const team = defineInstallation({
  name: "team", runtimes: [runtime],
  fills:{"hook:team.profiles":(raw:unknown)=>{const {role,accounts,cases,binding,config}=raw as {role:string;accounts:string[];cases:{protocol:string}[];binding:{kind:string};config:{name:string}};return role==="worker"&&config.name==="team"&&binding.kind==="case"&&cases[0]?.protocol==="task"?accounts:[]}},
  spec: () => installation({name:"team", roles:[worker], classes:[ops], protocols:[task], root:task,
    roster:{seating:{}, caps:{}, bindings:{worker:{by:"case"}}}}),
});
export const {declare,call}=team
`;

it("keeps a single shared grant across concurrent hosts and shares a limit before failover", () => {
  withScratchDir("telar-runtime-lease-", (dir) => {
    const bin = telarBinary();
    const env = {
      ...process.env,
      HOME: dir,
      XDG_CACHE_HOME: join(dir, "cache"),
      XDG_STATE_HOME: join(dir, "state"),
      XDG_DATA_HOME: join(dir, "data"),
      XDG_CONFIG_HOME: join(dir, "config"),
    };
    const run = (name: string, ...args: string[]) => {
      const result = spawnSync(bin, args, { cwd: join(dir, name), env, encoding: "utf8" });
      expect(result.status, result.stdout + result.stderr).toBe(0);
      return result.stdout;
    };
    const actors = ["alpha", "beta"];
    const accounts = ["expired", "primary", "backup"];
    const log = join(dir, "launches");
    const script = join(dir, "runtime.mjs");
    writeFileSync(
      script,
      `
      import { appendFileSync,writeFileSync } from "node:fs";
      import { execFileSync,spawnSync } from "node:child_process";
      import { createInterface } from "node:readline";
      const [,,name,profile] = process.argv;
      const account=process.env.TELAR_ACCOUNT;
      if(account!==profile) throw new Error("account mismatch");
      appendFileSync(${JSON.stringify(log)},name+" "+account+"\\n");
      const reply=(msg,result)=>process.stdout.write(JSON.stringify({jsonrpc:"2.0",id:msg.id,result})+"\\n");
      for await (const line of createInterface({input:process.stdin})){
        const msg=JSON.parse(line);
        if(msg.method==="initialize") reply(msg,{protocolVersion:1,agentCapabilities:{}});
        if(msg.method==="session/new") reply(msg,{sessionId:name+"-"+account});
        if(msg.method==="session/prompt") {
          if(account==="primary"){
            reply(msg,{stopReason:"rate_limited",retryAfter:"2099-01-01T00:00:00Z"});
            continue;
          }
          if(name==="alpha"){
            const env={...process.env};
            const forged=${JSON.stringify(join(dir, "return.json"))};
            writeFileSync(forged,JSON.stringify({kind:"return"}));
            const rejection=spawnSync(process.env.TELAR_BIN,["answer","c-000006",forged],{encoding:"utf8",env:{...env,TELAR_SEAT:"machine/s-000003"},cwd:${JSON.stringify(join(dir, "machine"))}});
            appendFileSync(${JSON.stringify(join(dir, "refusal"))},rejection.stderr+rejection.stdout);
            delete env.TELAR_SEAT;
            execFileSync(process.env.TELAR_BIN,["host","--once"],{env,cwd:${JSON.stringify(join(dir, "beta"))},stdio:"pipe"});
            appendFileSync(${JSON.stringify(log)},"contended\\n");
          }
          const file=${JSON.stringify(join(dir, "answer.json"))};
          writeFileSync(file,"{}");
          execFileSync(process.env.TELAR_BIN,["answer","c-000001",file],{stdio:"pipe"});
          reply(msg,{stopReason:"end_turn",usage:{inputTokens:1,outputTokens:1}});
        }
      }
    `,
    );
    mkdirSync(join(dir, "machine"));
    writeFileSync(
      join(dir, "machine", "installation.ts"),
      `
      import {machine as std} from "telar/std"
      export const machine = std.withReaders({sample:(_id,now)=>({kind:"observed",observedAt:now,windows:[{id:"short",usedFraction:0.1,...(_id==="expired"?{resetsAt:now}:{})}]})})
      export const {declare,call}=machine
    `,
    );
    run("machine", "init", "./installation.ts");
    const machine = {
      name: "machine",
      capacity: { turns: 1 },
      accounts: Object.fromEntries(accounts.map((id) => [id, { provider: "sample", cap: 1 }])),
      installations: Object.fromEntries(actors.map((name) => [name, { accounts }])),
      policy: {
        spend: [["expired"], ["primary"], ["backup"]],
        quota: { refreshMs: 500, staleAfterMs: 600000 },
        leases: { heartbeatMs: 1, expiresAfterMs: 15000 },
      },
    };
    writeFileSync(
      join(dir, "machine", "telar.config.ts"),
      `import {machine} from "./installation.ts"
      export default machine.config(${JSON.stringify(machine)})`,
    );
    run("machine", "update");
    run("machine", "check");
    run("machine", "host", "--once");
    for (const name of [...actors, "unrelated"]) {
      mkdirSync(join(dir, name));
      writeFileSync(join(dir, name, "installation.ts"), teamInstallation.replaceAll("team", name));
      run(name, "init", "./installation.ts");
      const profiles = accounts.toReversed().map((account) => ({
        runtime: name + "/runtime/sample/1",
        account,
        group: "sample",
        cfg: { executable: process.execPath, args: [script, name] },
      }));
      const config = {
        name,
        seating: {
          roles: { worker: { machine: "machine", profileHook: name + ".profiles", profiles } },
        },
      };
      writeFileSync(
        join(dir, name, "telar.config.ts"),
        `import {${name} as team} from "./installation.ts"
        export default {...team.config(${JSON.stringify(config)}),initialCases:[{kind:"open",protocol:"task",data:{}}]}`,
      );
      run(name, "update");
      if (name === "unrelated") {
        const refusal = spawnSync(bin, ["check"], { cwd: join(dir, name), env, encoding: "utf8" });
        expect(refusal.status).not.toBe(0);
        expect(refusal.stdout + refusal.stderr).toContain("seating.roles.worker.machine");
      } else {
        run(name, "check");
      }
    }
    run("alpha", "host", "--once");
    expect(readFileSync(log, "utf8")).toEqual("alpha primary\nalpha backup\ncontended\n");
    expect(readFileSync(join(dir, "refusal"), "utf8")).toContain("Only the runtime host");
    run("beta", "host", "--once");
    expect(readFileSync(log, "utf8")).toEqual(
      "alpha primary\nalpha backup\ncontended\nbeta backup\n",
    );
    const leases = run("machine", "query", "leases", "--json");
    expect(leases).toContain("limitedUntil");
    expect(leases).toContain("refresh");
    expect(leases).not.toContain("executable");
    for (const name of [...actors, "machine"]) run(name, "replay");
  });
});
