import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { telarBinary, withScratchDir } from "./telar-bin.js";
import { describe, expect, it } from "vitest";
import {
  SpecCompileError,
  answer,
  compile,
  contract,
  defineInstallation,
  fields,
  guide,
  installation,
  protocol,
  role,
  slot,
  step,
  t,
} from "../src/spec.js";

const worker = role("worker", { view: "all" });
const workData = fields({ title: t.string({ nonEmpty: true }) });
const doneAns = contract("done-ans", {});

function buildInstallation(opts?: {
  readonly protocolSlots?: Readonly<
    Record<string, readonly ["queued" | "building" | "done", ...("queued" | "building" | "done")[]]>
  >;
  readonly needSlot?: string;
  readonly rosterSlots?: Readonly<Record<string, number | { limit: number; reserved: number }>>;
}) {
  const work = protocol("work", {
    states: ["queued", "building", "done"],
    start: "queued",
    final: ["done"],
    slots: opts?.protocolSlots ?? { build: ["building"] },
    data: workData,
    steps: [
      step("enter", {
        from: "queued",
        to: "building",
        needs: [slot(opts?.needSlot ?? "build", { guide: guide`wait for build slot` })],
      }),
      step("finish", {
        from: "building",
        to: "done",
        needs: [answer(worker, doneAns)],
      }),
    ],
  });
  return installation({
    name: "slot-demo",
    roles: [worker],
    classes: [],
    root: work,
    protocols: [work],
    roster: {
      seating: {},
      bindings: { worker: { by: "all" } },
      caps: {},
      ...(opts?.rosterSlots !== undefined ? { slots: opts.rosterSlots } : {}),
    },
  });
}

describe("named slots", () => {
  it("compiles protocol.slots, slot() needs, and roster.slots to wire format", () => {
    const wire = compile(buildInstallation({ rosterSlots: { build: 2 } }));
    expect(wire.protocols["work"]?.slots).toEqual({ build: ["building"] });
    expect(wire.protocols["work"]?.steps[0]?.needs).toEqual([
      { kind: "slot", slot: "build", guide: "wait for build slot" },
    ]);
    expect(wire.roster.slots).toEqual({ build: 2 });
  });

  it("keeps reservations inside the adopted capacity", () => {
    const build = { limit: 3, reserved: 1 };
    expect(compile(buildInstallation({ rosterSlots: { build } })).roster.slots).toEqual({ build });
    for (const reserved of [-1, 0.5, 4]) {
      expect(() =>
        compile(buildInstallation({ rosterSlots: { build: { limit: 3, reserved } } })),
      ).toThrow(SpecCompileError);
    }
  });

  it("omits roster.slots when unset", () => {
    const wire = compile(buildInstallation());
    expect(wire.roster.slots).toBeUndefined();
  });

  it("rejects invalid slot declarations, needs, and capacities", () => {
    expect(() => compile(buildInstallation({ needSlot: "missing" }))).toThrow(SpecCompileError);
    expect(() => compile(buildInstallation({ protocolSlots: { build: ["done"] } }))).toThrow(
      SpecCompileError,
    );
    expect(() =>
      compile(buildInstallation({ protocolSlots: { build: ["building", "building"] } })),
    ).toThrow(SpecCompileError);
    expect(() => compile(buildInstallation({ rosterSlots: { ghost: 1 } }))).toThrow(
      SpecCompileError,
    );
    expect(() => compile(buildInstallation({ rosterSlots: { build: 0 } }))).toThrow(
      SpecCompileError,
    );
    expect(() => compile(buildInstallation({ rosterSlots: { build: 1.5 } }))).toThrow(
      SpecCompileError,
    );
  });

  it("merges host config.slots into roster.slots in defineInstallation", () => {
    const inst = defineInstallation({
      name: "slot-demo",
      spec: () => buildInstallation(),
    });
    const configured = inst.config({ name: "slot-demo", slots: { build: 3 } });
    expect(configured.spec.roster.slots).toEqual({ build: 3 });

    const reply = inst.call({
      type: "call",
      id: "1",
      point: "install:spec",
      args: { config: { name: "slot-demo", slots: { build: 4 } } },
    });
    expect(reply.type).toBe("answer");
    if (reply.type === "answer") {
      expect(reply.value).toMatchObject({ roster: { slots: { build: 4 } } });
    }
  });
});

it("explains the next build admission through the host and a reopened trail", () => {
  const bin = telarBinary();
  withScratchDir("telar-ts-queue-", (dir) => {
    const cwd = join(dir, "team");
    mkdirSync(cwd);
    const env = {
      ...process.env,
      HOME: dir,
      XDG_CONFIG_HOME: join(dir, "cfg"),
      XDG_DATA_HOME: join(dir, "data"),
      XDG_STATE_HOME: join(dir, "state"),
      XDG_CACHE_HOME: join(dir, "cache"),
    };
    const run = (...args: string[]) =>
      execFileSync(bin, args, { cwd, env, encoding: "utf8", stdio: "pipe" });
    writeFileSync(
      join(cwd, "installation.ts"),
      `import {answer,contract,defineInstallation,fields,guide,installation,protocol,role,slot,step,t} from "telar/spec";
import {workViews} from "telar/std";
const worker=role("worker",{view:"all"});
const done=contract("finish",{});
const work=protocol("work",{states:["queued","building","done"],start:"queued",final:["done"],slots:{build:["building"]},data:fields({title:t.string({nonEmpty:true})}),steps:[
    step("enter",{from:"queued",to:"building",needs:[slot("build",{guide:guide\`wait for build slot\`})]}),
    step("finish",{from:"building",to:"done",needs:[answer(worker,done)]}),
]});
export const acme=defineInstallation({
    name:"acme", views:workViews,
    spec:()=>installation({name:"acme",roles:[worker],classes:[],protocols:[work],root:work,roster:{seating:{},caps:{},bindings:{worker:{by:"all"}},slots:{build:{limit:2,reserved:1}}}})
});
export const {declare,call}=acme;`,
    );
    run("init", "./installation.ts");
    writeFileSync(
      join(cwd, "telar.config.ts"),
      `import {acme} from "./installation.ts";
export default {...acme.config({name:"acme",seating:{roles:{worker:{manual:true}}}}),
    initialCases:[
        {kind:"open",protocol:"work",data:{title:"first"}},
        {kind:"open",protocol:"work",data:{title:"second"}}
    ],
};`,
    );
    run("update");
    expect(run("check")).toContain("CHECKED acme");
    run("host", "--once");
    const query = (...args: string[]): unknown => JSON.parse(run("query", ...args, "--json"));
    const waiting = {
      slot: "build",
      caseId: "c-000002",
      position: 1,
      reason: "reserved",
      used: 1,
      idleReserved: 1,
      capacity: 2,
    };
    expect(query("queue")).toMatchObject({
      rows: [{ caseId: "c-000001", reason: "holding" }, waiting],
    });
    expect(query("explain-work", "c-000002")).toMatchObject({ rows: [waiting] });
    writeFileSync(join(cwd, "finish.json"), "{}");
    const recorded = execFileSync(bin, ["answer", "c-000001", "finish.json"], {
      cwd,
      env: { ...env, TELAR_SEAT: "acme/s-000001" },
      encoding: "utf8",
      stdio: "pipe",
    });
    expect(recorded).toContain("ANSWER_RECORDED c-000001");
    expect(query("queue")).toMatchObject({
      rows: [{ caseId: "c-000002", reason: "holding", position: null }],
    });
    expect(run("replay")).toContain("REPLAY_OK acme");
  });
});
