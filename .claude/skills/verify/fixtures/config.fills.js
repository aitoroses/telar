// The guild installation's input:guild.config-check fill: it answers
// guild.team from the scenario config's team, or fails with BAD_CFG.
const NAME = "guild";
const FILLS = ["input:guild.config-check"];
function fill(frame) {
  const team = frame.args.scenarioConfig && frame.args.scenarioConfig.team;
  if (!team) return { error: { code: "BAD_CFG", message: "config has no team" } };
  return { extensions: { "guild.config-errors": [], "guild.team": team } };
}
