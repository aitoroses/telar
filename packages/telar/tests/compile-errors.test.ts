import { describe, expect, it } from "vitest";
import {
  SpecCompileError,
  ack,
  answer,
  anyChildEndedIn,
  bound,
  check,
  childrenEndedIn,
  compile,
  contract,
  defineAction,
  defineClass,
  field,
  fields,
  guide,
  installation,
  message,
  protocol,
  redeliver,
  role,
  step,
  t,
} from "../src/spec.js";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const cls = defineClass("gov", { authorized: [user] });
const baseData = fields({ title: nonEmpty });

function minimalInst(overrides?: Partial<Parameters<typeof installation>[0]>) {
  const p = protocol("root", {
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    data: baseData,
    steps: [step("close", { from: "open", to: "done" })],
  });
  return installation({
    name: "demo",
    roles: [user],
    classes: [cls],
    root: p,
    protocols: [p],
    roster: { seating: {}, caps: {}, grants: {} },
    ...overrides,
  });
}

describe("compile() structural validation", () => {
  it("rejects invalid installation names", () => {
    expect(() => compile(minimalInst({ name: "Bad_Name" }))).toThrow(SpecCompileError);
  });

  it("rejects undeclared root protocol", () => {
    const otherProto = protocol("other", {
      states: ["a", "b"],
      start: "a",
      final: ["b"],
      data: baseData,
      steps: [step("go", { from: "a", to: "b" })],
    });
    expect(() => compile(minimalInst({ root: otherProto }))).toThrow(/unknown root protocol/);
  });

  it("lowers a reused contract once per compilation", () => {
    const shape = contract("shared", { text: nonEmpty });
    let reads = 0;
    const shared = {
      ...shape,
      get schema() {
        reads++;
        return shape.schema;
      },
    };
    const p = protocol("root", {
      states: ["open", "mid", "done"],
      start: "open",
      final: ["done"],
      data: baseData,
      steps: [
        step("one", { from: "open", to: "mid", needs: [answer(user, shared)] }),
        step("two", { from: "mid", to: "done", needs: [answer(user, shared)] }),
      ],
    });
    const input = minimalInst({ root: p, protocols: [p] });
    reads = 0;
    const first = compile(input);
    expect(reads).toBe(1);
    expect(compile(input)).toEqual(first);
    expect(reads).toBe(2);
  });

  it("rejects conflicting schemas with the same name", () => {
    const s1 = contract("dup", { a: nonEmpty });
    const s2 = contract("dup", { b: nonEmpty });
    const p = protocol("root", {
      states: ["open", "mid", "done"],
      start: "open",
      final: ["done"],
      data: baseData,
      steps: [
        step("one", { from: "open", to: "mid", needs: [answer(user, s1)] }),
        step("two", { from: "mid", to: "done", needs: [answer(user, s2)] }),
      ],
    });
    expect(() => compile(minimalInst({ root: p, protocols: [p] }))).toThrow(/conflicting schema/);
  });

  it("rejects a message template referencing an unknown payload field", () => {
    const payload = contract("p", { ok: nonEmpty });
    const bad = field<string>("nope");
    const m = message("bad-msg", {
      payload,
      template: guide`Hi ${bad}`,
      ack: ack.none(),
    });
    expect(() => compile(minimalInst({ messages: [m] }))).toThrow(/unknown template placeholder/);
  });

  it("rejects out-of-range caps, spendCapUsd, ack deadlines, and bounds", () => {
    expect(() =>
      compile(minimalInst({ roster: { seating: {}, caps: { a: 1.5 }, grants: {} } })),
    ).toThrow(/cap must be/);
    expect(() =>
      compile(minimalInst({ roster: { seating: {}, caps: {}, spendCapUsd: 0, grants: {} } })),
    ).toThrow(/spendCapUsd/);

    const payload = contract("p", { ok: nonEmpty });
    const badAck = message("m", {
      payload,
      template: (f) => guide`${f.ok}`,
      ack: ack.read({ within: 0, onMiss: [redeliver()] }),
    });
    expect(() => compile(minimalInst({ messages: [badAck] }))).toThrow(/positive safe integer/);

    const p = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: baseData,
      steps: [
        step("close", {
          from: "open",
          to: "done",
          bound: bound({ max: 0, onLimit: user }),
        }),
      ],
    });
    expect(() => compile(minimalInst({ root: p, protocols: [p] }))).toThrow(
      /positive safe integer/,
    );
  });

  it("rejects guide templates referencing unknown fields", () => {
    const badField = field<string>("missing");
    const p = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: baseData,
      steps: [
        step("close", {
          from: "open",
          to: "done",
          guide: guide`Bad ${badField}`,
        }),
      ],
    });
    expect(() => compile(minimalInst({ root: p, protocols: [p] }))).toThrow(
      /unknown template placeholder/,
    );
  });

  it("emits JSON object rules and rejects non-finite rule values", () => {
    const rules = { projects: { demo: { defaultBranch: "main" } } };
    expect(compile(minimalInst({ rules })).rules).toEqual(rules);
    expect(() => compile(minimalInst({ rules: { bad: Number.NaN } }))).toThrow(/non-finite number/);
  });

  it("validates standing states and omits standing from wire JSON when empty", () => {
    const omitted = compile(minimalInst());
    const omittedRoot = omitted.protocols["root"];
    expect(omittedRoot).toBeDefined();
    expect(omittedRoot !== undefined && "standing" in omittedRoot).toBe(false);

    const emptyStanding = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      standing: [],
      data: baseData,
      steps: [step("close", { from: "open", to: "done" })],
    });
    const compiledEmpty = compile(minimalInst({ root: emptyStanding, protocols: [emptyStanding] }));
    const emptyRoot = compiledEmpty.protocols["root"];
    expect(emptyRoot !== undefined && "standing" in emptyRoot).toBe(false);
    expect(compiledEmpty).toEqual(omitted);

    const valid = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      standing: ["open"],
      data: baseData,
      steps: [step("close", { from: "open", to: "done" })],
    });
    const compiledValid = compile(minimalInst({ root: valid, protocols: [valid] }));
    expect(compiledValid.protocols["root"]?.standing).toEqual(["open"]);

    const withFinal = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      standing: ["done"],
      data: baseData,
      steps: [step("close", { from: "open", to: "done" })],
    });
    expect(() => compile(minimalInst({ root: withFinal, protocols: [withFinal] }))).toThrow(
      /standing state .* cannot be final/,
    );

    const withDup = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      standing: ["open", "open"],
      data: baseData,
      steps: [step("close", { from: "open", to: "done" })],
    });
    expect(() => compile(minimalInst({ root: withDup, protocols: [withDup] }))).toThrow(
      /duplicate standing state/,
    );

    const withUnknown = { ...valid, standing: ["ghost"] };
    expect(() => compile(minimalInst({ root: withUnknown, protocols: [withUnknown] }))).toThrow(
      /standing state .* not in states/,
    );
  });

  it("checks a child reply against the receiving protocol and the child", () => {
    const reply = {
      protocol: "reply",
      state: "sent",
      parentField: "title",
      childField: "request",
      recipientField: "recipient",
      field: "result",
    };
    const child = protocol("reply", {
      states: ["open", "sent"],
      start: "open",
      final: ["sent"],
      data: fields({ request: nonEmpty, recipient: nonEmpty, result: nonEmpty }),
      steps: [step("send", { from: "open", to: "sent" })],
    });
    const root = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty, childReply: nonEmpty }),
      children: [child],
      steps: [step("close", { from: "open", to: "done" })],
    });
    const build = (childReply: typeof reply, duplicate = false) => {
      const brief = { root: { childReply, ...(duplicate ? { fields: ["childReply"] } : {}) } };
      const reader = role("reader", { view: "blind", brief });
      return compile(minimalInst({ roles: [user, reader], root, protocols: [root, child] }));
    };
    expect(build(reply).roles["reader"]?.brief).toEqual({ root: { childReply: reply } });
    for (const key of Object.keys(reply)) {
      expect(() => build({ ...reply, [key]: "missing" })).toThrow(`childReply.${key}`);
    }
    expect(() => build({ ...reply, state: "open" })).toThrow("childReply.state");
    expect(() => build(reply, true)).toThrow("childReply conflicts");
  });

  it("compiles and validates protocol display and role brief maps", () => {
    const dataFields = fields({
      project: t.string({ nonEmpty: true }),
      doneWhen: t.string({ nonEmpty: true }),
    });
    const lead = role("lead", {
      view: "all",
      brief: {
        root: {
          fields: [dataFields.doneWhen],
          sections: [{ view: "decisions", args: { case: "$case" }, show: ["note"], limit: 3 }],
        },
      },
    });
    const p = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: dataFields,
      display: {
        title: (d) => guide`Ship ${d.project} (${d.doneWhen})`,
        fields: [dataFields.project, dataFields.doneWhen],
        sections: [{ view: "decisions", args: { case: "$case", project: dataFields.project } }],
      },
      steps: [step("close", { from: "open", to: "done" })],
    });
    const compiled = compile(
      installation({
        name: "display-ok",
        roles: [lead],
        classes: [defineClass("ops", { authorized: [lead] })],
        root: p,
        protocols: [p],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiled.protocols["root"]?.display).toEqual({
      title: "Ship {{project}} ({{doneWhen}})",
      fields: ["project", "doneWhen"],
      sections: [{ view: "decisions", args: { case: "$case", project: { $field: "project" } } }],
    });
    expect("prompt" in (compiled.protocols["root"]?.display ?? {})).toBe(false);
    expect("link" in (compiled.protocols["root"]?.display ?? {})).toBe(false);
    expect(compiled.roles["lead"]?.brief).toEqual({
      root: {
        fields: ["doneWhen"],
        sections: [{ view: "decisions", args: { case: "$case" }, show: ["note"], limit: 3 }],
      },
    });

    const withPromptAndLink = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: dataFields,
      display: {
        title: (d) => guide`Ship ${d.project}`,
        prompt: (d) => guide`Approve ${d.project} for release?`,
        link: (d) => guide`https://chat.example/t/${d.project}`,
      },
      steps: [step("close", { from: "open", to: "done" })],
    });
    const compiledPrompt = compile(
      installation({
        name: "display-prompt-ok",
        roles: [lead],
        classes: [defineClass("ops", { authorized: [lead] })],
        root: withPromptAndLink,
        protocols: [withPromptAndLink],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(compiledPrompt.protocols["root"]?.display).toEqual({
      title: "Ship {{project}}",
      prompt: "Approve {{project}} for release?",
      link: "https://chat.example/t/{{project}}",
    });

    for (const badDisplay of [
      { title: guide`Ship ${"ghost"}` },
      { prompt: guide`Approve ${"ghost"}?` },
      { link: guide`https://chat.example/t/${"ghost"}` },
    ]) {
      const badProto = protocol("root", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data: dataFields,
        display: badDisplay,
        steps: [step("close", { from: "open", to: "done" })],
      });
      expect(() =>
        compile(
          installation({
            name: "bad-display",
            roles: [lead],
            classes: [defineClass("ops", { authorized: [lead] })],
            root: badProto,
            protocols: [badProto],
            roster: { seating: {}, caps: {}, grants: {} },
          }),
        ),
      ).toThrow(/unknown template placeholder "ghost"/);
    }
  });

  it("restricts github:token network grant secret to https://api.github.com and observer/action owners", () => {
    const lead = role("lead", { view: "all" });
    const p = protocol("root", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({}),
      steps: [step("close", { from: "open", to: "done" })],
    });
    const empty = contract("empty", {});
    const acmeCheck = check("acme.ci", {
      input: empty,
      observe: { observer: "acme/observe/ci/1", params: {} },
    });
    const acmeAction = defineAction({
      id: "acme/action/rerun/1",
      input: empty,
      output: empty,
      run: () => ({}),
    });
    const makeSpec = (
      network: {
        readonly scheme?: "http" | "https";
        readonly authority: string;
        readonly secrets: readonly string[];
      },
      owners: "observer" | "action" | "none" = "observer",
    ) =>
      compile(
        installation({
          name: "gh-secret",
          roles: [lead],
          classes: [defineClass("ops", { authorized: [lead] })],
          ...(owners === "observer" ? { checks: [acmeCheck] } : {}),
          ...(owners === "action" ? { actions: [acmeAction] } : {}),
          root: p,
          protocols: [p],
          roster: { seating: {}, caps: {}, grants: { acme: { network: [network] } } },
        }),
      );

    expect(
      makeSpec({ scheme: "https", authority: "api.github.com", secrets: ["github:token"] }).roster
        .grants["acme"]?.network?.[0]?.secrets,
    ).toEqual(["github:token"]);
    expect(
      makeSpec({ authority: "API.GITHUB.COM", secrets: ["github:token"] }, "action").roster.grants[
        "acme"
      ]?.network?.[0]?.secrets,
    ).toEqual(["github:token"]);

    expect(() =>
      makeSpec({ scheme: "https", authority: "api.github.com", secrets: ["github:token"] }, "none"),
    ).toThrow(/github:token.*observer or action/);

    for (const bad of [
      { scheme: "http" as const, authority: "127.0.0.1:9", secrets: ["github:token"] },
      { scheme: "http" as const, authority: "api.github.com", secrets: ["github:token"] },
      { scheme: "https" as const, authority: "api.github.com:443", secrets: ["github:token"] },
      { scheme: "https" as const, authority: "example.com", secrets: ["github:token"] },
    ]) {
      expect(() => makeSpec(bad)).toThrow(/github:token.*api\.github\.com/);
    }
    expect(() =>
      makeSpec({ scheme: "https", authority: "api.github.com", secrets: ["github:other"] }),
    ).toThrow(/invalid secret reference/);
  });

  it("compiles childrenEndedIn and anyChildEndedIn wire shapes and rejects invalid options", () => {
    const lead = role("lead", { view: "all" });
    const doneAns = contract("done-ans", t.tagged("Done", {}));
    const task = protocol("task", {
      states: ["open", "done", "dropped"],
      start: "open",
      final: ["done", "dropped"],
      data: fields({}),
      steps: [
        step("finish", { from: "open", to: "done", needs: [answer(lead, doneAns)] }),
        step("drop", { from: "open", to: "dropped", needs: [answer(lead, doneAns)] }),
      ],
    });
    const compileWith = (need: ReturnType<typeof childrenEndedIn>) => {
      const parent = protocol("parent", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data: fields({}),
        children: [task],
        steps: [step("go", { from: "open", to: "done", needs: [need] })],
      });
      return compile(
        installation({
          name: "children-wire",
          roles: [lead],
          classes: [defineClass("ops", { authorized: [lead] })],
          root: parent,
          protocols: [parent, task],
          roster: { seating: {}, caps: {}, grants: {} },
        }),
      );
    };

    const single = compileWith(childrenEndedIn(task, "done", { allowEmpty: false }));
    expect(single.protocols["parent"]?.steps[0]?.needs[0]).toEqual({
      kind: "children",
      protocol: "task",
      condition: "ended-in",
      state: "done",
      allowEmpty: false,
    });

    const multi = compileWith(childrenEndedIn(task, ["done", "dropped"], { allowEmpty: false }));
    expect(multi.protocols["parent"]?.steps[0]?.needs[0]).toEqual({
      kind: "children",
      protocol: "task",
      condition: "ended-in",
      states: ["done", "dropped"],
      allowEmpty: false,
    });

    const anySingle = compileWith(anyChildEndedIn(task, "done"));
    expect(anySingle.protocols["parent"]?.steps[0]?.needs[0]).toEqual({
      kind: "children",
      protocol: "task",
      condition: "any-ended-in",
      state: "done",
      allowEmpty: false,
    });

    const anyMulti = compileWith(anyChildEndedIn(task, ["done", "dropped"]));
    expect(anyMulti.protocols["parent"]?.steps[0]?.needs[0]).toEqual({
      kind: "children",
      protocol: "task",
      condition: "any-ended-in",
      states: ["done", "dropped"],
      allowEmpty: false,
    });

    expect(() =>
      compileWith({
        kind: "children-need",
        protocol: task,
        condition: "any-ended-in",
        state: "done",
        allowEmpty: true,
      }),
    ).toThrow(/allowEmpty cannot be true/);
    expect(() =>
      compileWith({
        kind: "children-need",
        protocol: task,
        condition: "ended-in",
        states: [],
        allowEmpty: false,
      }),
    ).toThrow(/must not be empty/);
    expect(() =>
      compileWith(childrenEndedIn(task, ["done", "done"], { allowEmpty: false })),
    ).toThrow(/duplicate children state/);
    expect(() =>
      compileWith({
        kind: "children-need",
        protocol: task,
        condition: "any-ended-in",
        states: [],
        allowEmpty: false,
      }),
    ).toThrow(/must not be empty/);
    expect(() => compileWith(anyChildEndedIn(task, ["done", "done"]))).toThrow(
      /duplicate children state/,
    );
  });
});
