// A guild installation whose install:warn fill fails: check must degrade to a warning.
const NAME = "guild";
const FILLS = ["install:warn"];
function fill(frame) {
  return { error: { code: "PROBE_DOWN", message: "network probe failed" } };
}
