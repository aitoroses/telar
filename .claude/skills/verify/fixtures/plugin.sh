#!/bin/sh
set -eu
calls="$1"
echo x >>"$calls.launches"
echo '{"type":"declare","v":1,"name":"verify-config","capabilities":[],"opens":[],"fills":["input:guild.config-check"],"wraps":[]}'
while IFS= read -r line; do
    printf '%s\n' "$line" >>"$calls"
    id="$(printf '%s' "$line" | jq -r .id)"
    team="$(printf '%s' "$line" | jq -r '.args.scenarioConfig.team // empty')"
    if [ -n "$team" ]; then
        jq -cn --arg id "$id" --arg team "$team" '{type: "answer", id: $id, value: {extensions: {"guild.config-errors": [], "guild.team": $team}}}'
    else
        jq -cn --arg id "$id" '{type: "error", id: $id, code: "BAD_CFG", message: "config has no team"}'
    fi
done
