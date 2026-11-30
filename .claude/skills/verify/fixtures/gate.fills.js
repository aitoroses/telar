// The guild installation's send hook: it withholds any message whose frame
// mentions "secret" and allows every other one.
const NAME = "guild";
const FILLS = ["hook:guild.send"];
function fill(frame) {
  if (JSON.stringify(frame.args).includes("secret")) return { allow: false, reason: "verify-deny" };
  return { allow: true };
}
