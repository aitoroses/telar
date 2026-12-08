const NAME = "up";
const FILLS = ["upcaster:up/upcaster/work/1"];
function fill(frame) {
  return { data: { ...frame.args.data, owner: "upcast" } };
}
