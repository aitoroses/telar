#!/bin/sh
set -eu
R="$1"
. "$R/env.sh"
if [ "${2:-}" = all ]; then
  cd "$R"
  "$T" status --all > "$R/status.txt" 2> "$R/status.err"
else
  cd "$R/team"
  "$T" status > "$R/status.txt" 2> "$R/status.err"
fi
awk '
function ids(s, re,   out, m) {
  out = ""
  while (match(s, re)) { m = substr(s, RSTART, RLENGTH); out = out (out == "" ? "" : ",") m; s = substr(s, RSTART + RLENGTH) }
  return out
}
NR == 1 { first = $0; if ($0 ~ /pollRecentTurns|completedTurns|lastState|holder|runner|"/) leak++; next }
/^[^ \t]/ {
  low = tolower($0); sec = ""
  if (low ~ /^imports/) sec = "imports"
  else if (low ~ /stuck/) sec = "stuck"
  else if (low ~ /deadlock/) sec = "deadlock"
  else if (low ~ /waiting on you/) sec = "waiting"
  else if (low ~ /working/) sec = "working"
  if (sec != "" && sec != "imports") order = order (order == "" ? "" : ",") sec
}
{
  body[sec] = body[sec] " " $0
  if (sec != "stuck" && $0 ~ /thread-w1/) leak++
  if ($0 ~ /pollRecentTurns|completedTurns|lastState|holder|runner|"/) leak++
  if (sec == "waiting" && $0 ~ /c-000001/) standing_row++
  if (sec == "waiting" && $0 ~ /\+ *[0-9]+ *standing/) { s = $0; sub(/^[ \t]+/, "", s); gsub(/ +/, " ", s); plus = s }
  if (sec == "waiting" && $0 ~ /c-000002/) wrow = ($0 ~ /owner/ ? "owner" : "no-role")
  if (sec == "working" && $0 ~ /c-000003/) krow = ($0 ~ /worker/ ? "worker" : "no-role") ($0 ~ /open/ ? " open" : " no-state")
}
END {
  f = first; gsub(/[0-9]+\.[0-9]+\.[0-9]+/, "X.Y.Z", f); gsub(/[ \t]+/, " ", f)
  print "first: " f
  print "imports: " (body["imports"] ~ /acme\/team-kit@v0\.24\.0/ ? "team-kit@v0.24.0" : "missing") (body["imports"] ~ /github:/ ? " github:" : "")
  print "order: " order
  print "stuck: " ids(body["stuck"], "s-[0-9]+") " " ids(body["stuck"], "thread-[a-z0-9]+")
  print "deadlocked: " ids(body["deadlock"], "c-[0-9]+")
  print "waiting on you: " ids(body["waiting"], "c-[0-9]+") " " wrow " | " plus " | standing rows " standing_row + 0
  print "working now: " ids(body["working"], "c-[0-9]+") " " ids(body["working"], "s-[0-9]+") " " krow
  print "leaks: " leak + 0
}' "$R/status.txt"
