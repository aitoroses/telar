const tests = [{"scenario":{"format":"telar.scenario/1","id":"verify/host-open","title":"a project case opens and waits on the lead's build answer","spec":{"format":"telar.spec/1","name":"host-live","schemas":{"d":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}}}},"ans":{"kind":"struct","fields":{"head":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"ci.green":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","built","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"build","from":"open","to":"built","needs":[{"kind":"answer","roles":["lead"],"shape":"ans"}],"then":[]},{"name":"green","from":"built","to":"done","needs":[{"kind":"check","check":"ci.green","args":{"project":{"$field":"project"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}},"steps":[{"input":{"kind":"open","protocol":"p","data":{"project":"alpha"},"as":"c"},"expect":{"result":{"ok":true},"states":{"$c":"open"}}}]}}];
const spec = tests[0].scenario.spec;
export const fixture = { config: (settings) => settings };
const RUNNER = ["runner:wake", "runner:poll", "runner:end"];
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: RUNNER, wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "runner:wake") return answer({ ref: "ref-" + frame.args.seat.seat, state: "idle" });
  if (frame.point === "runner:poll") return answer({ ref: frame.args.ref, state: "idle" });
  if (frame.point === "runner:end") return answer(null);
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
