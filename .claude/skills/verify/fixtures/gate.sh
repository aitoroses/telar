#!/bin/sh
set -eu
d="$1"
mkdir -p "$d"
touch "$d/verdicts"
echo x >>"$d/launches"
echo '{"type":"declare","v":1,"name":"verify-gate","capabilities":[],"opens":[],"fills":["hook:guild.send"],"wraps":[]}'
while IFS= read -r line; do
    printf '%s\n' "$line" >>"$d/calls"
    id="$(printf '%s' "$line" | jq -r .id)"
    verdict="$(head -n 1 "$d/verdicts")"
    tail -n +2 "$d/verdicts" >"$d/verdicts.next"
    mv "$d/verdicts.next" "$d/verdicts"
    if [ "$verdict" = deny ]; then
        jq -cn --arg id "$id" '{type: "answer", id: $id, value: {allow: false, reason: "verify-deny"}}'
    else
        jq -cn --arg id "$id" '{type: "answer", id: $id, value: {allow: true}}'
    fi
done
