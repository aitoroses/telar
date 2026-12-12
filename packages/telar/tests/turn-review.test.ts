import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { it, expect } from "vitest";
import { telarBinary, withScratchDir } from "./telar-bin.js";

const fixture = `
import {defineInstallation,installation,role,contract,protocol,step,answer,fields,t,bound,slot} from "telar/spec"
import {workViews} from "telar/std"
const operator=role("operator",{view:"all"})
const worker=role("worker",{view:"all"})
const job=protocol("job",{data:fields({}),states:["queued","working","suspended","done"],start:"queued",final:["done"],slots:{build:["working"]},
steps:[
step("start",{from:"queued",to:"working",needs:[slot("build")]}),
step("finish",{from:"working",to:"done",needs:[answer(worker,contract("finish",{}))]}),
step("suspend",{from:"working",to:"suspended",optional:true,bound:bound({max:4,onLimit:operator}),needs:[answer(operator,contract("suspend",t.tagged("Suspend",{reason:t.string({nonEmpty:true})})))]}),
step("resume",{from:"suspended",to:"queued",needs:[answer(operator,contract("resume",{}))]})]})
export const team=defineInstallation({name:"team",views:workViews,spec:()=>installation({name:"team",roles:[worker,operator],classes:[],protocols:[job],root:job,
rules:{turnReview:{protocol:"job",state:"working",role:"worker",suspendTag:"Suspend",warnAfterMs:1,reviewAfterMs:2}},
roster:{seating:{},caps:{},slots:{build:1},bindings:{worker:{by:"case"},operator:{by:"all"}}}})})
export const {declare,call}=team
`;
it("keeps the slot until a reviewed turn is idle and readmits on resume", () => {
  withScratchDir("telar-turn-review-", (dir) => {
    const state = join(dir, "state", "telar", "team");
    const run = (...args: string[]) => {
      const r = spawnSync(telarBinary(), args, {
        encoding: "utf8",
        cwd: dir,
        env: {
          ...process.env,
          HOME: dir,
          XDG_CACHE_HOME: join(dir, "cache"),
          XDG_STATE_HOME: join(dir, "state"),
          XDG_CONFIG_HOME: join(dir, "config"),
          XDG_DATA_HOME: join(dir, "data"),
        },
      });
      return r.stdout + r.stderr;
    };
    writeFileSync(join(dir, "installation.ts"), fixture);
    expect(run("init", "./installation.ts")).toContain("INITIALIZED");
    writeFileSync(
      join(dir, "telar.config.ts"),
      `import {team} from "./installation.ts"
 export default {...team.config({name:"team",seating:{roles:{worker:{manual:true},operator:{manual:true}}}}),initialCases:[{kind:"open",protocol:"job",data:{}},{kind:"open",protocol:"job",data:{}}]}`,
    );
    expect(run("update")).toContain("UPDATED");
    expect(run("check")).toContain("CHECKED");
    run("host", "--once");
    const submit = () => run("answer", "c-000001", "input.json", "--seat", "s-000001");
    writeFileSync(join(dir, "input.json"), JSON.stringify({ _tag: "Suspend", reason: "Reviewed" }));
    expect(submit()).toContain("SUSPEND_UNCONFIRMED");
    for (const path of ["turns", "seats"]) mkdirSync(join(state, path), { recursive: true });
    const turn = (phase: string) =>
      writeFileSync(
        join(state, "turns", "s-000002.json"),
        JSON.stringify({
          seat: "s-000002",
          thread: "review",
          digest: "one",
          toldTurn: "turn:1",
          phase,
          cases: ["c-000001"],
          startedAtMs: 1,
        }),
      );
    const save = (value: object) =>
      writeFileSync(
        join(state, "seats", "s-000002.json"),
        JSON.stringify({ leaseAttempt: 1, ...value }),
      );
    turn("woken");
    save({ launchUnresolved: true });
    expect(submit()).toContain("SUSPEND_UNCONFIRMED");
    save({ activePgid: 10 });
    expect(submit()).toContain("SUSPEND_UNCONFIRMED");
    save({});
    turn("asked");
    expect(submit()).toContain("SUSPEND_NOT_DUE");
    expect(run("status", "--json")).not.toContain("review before suspension");
    turn("woken");
    expect(run("status", "--json")).toContain("review before suspension");
    expect(submit()).toContain("ANSWER_RECORDED");
    expect(run("case", "c-000002", "--json")).toContain('"state":"working"');
    writeFileSync(join(dir, "input.json"), "{}");
    expect(submit()).toContain("ANSWER_RECORDED");
    expect(run("case", "c-000001", "--json")).toContain('"state":"queued"');
    expect(run("replay")).toContain("REPLAY_OK");
  });
});
