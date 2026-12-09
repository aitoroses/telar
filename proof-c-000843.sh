set -u
SECTION=${1:?section}
S=.claude/skills/verify/scripts/verify.sh
F=.claude/skills/verify/fixtures
LOG=$(mktemp)
ck() { jq -nc --arg c "$1" --arg p "$2" '{kind:"world-event",event:{kind:"check",check:$c,args:{project:$p},ok:true}}'; }
op() { jq -nc --arg p "$1" --arg a "$2" '{kind:"open",protocol:"p",data:{project:$p},as:$a}'; }
st() { jq -nc --argjson i "$1" --argjson e "$2" --arg n "$3" '{note:$n,input:$i,expect:$e}'; }
need() { jq -nc --arg c "$1" '{kind:"check",check:$c,args:{project:{"$field":"project"}}}'; }
priority_steps() {
{
st "$(op a A)" '{"result":{"ok":true},"states":{"$A":"open"}}' "A opens"
st "$(ck start.ok a)" '{"states":{"$A":"working"}}' "A enters the build slot"
st "$(op b B)" '{"result":{"ok":true},"states":{"$B":"open"}}' "B opens before A parks"
st "$(ck park.ok a)" '{"states":{"$A":"parked","$B":"open"}}' "A parks and frees the slot"
st "$(op d D)" '{"result":{"ok":true},"states":{"$D":"open"}}' "D opens"
st "$(ck start.ok d)" '{"states":{"$D":"working"}}' "D takes the only slot"
st "$(ck start.ok b)" '{"states":{"$B":"open","$D":"working"}}' "B is ready but the slot is full"
st "$(ck resume.ok a)" '{"states":{"$A":"parked","$B":"open","$D":"working"}}' "returning A is ready but the slot is full"
st "$(ck finish.ok d)" '{"states":{"$D":"done","$A":"working","$B":"open"}}' "D leaves: returning A is admitted before the earlier new B"
st "$(ck finish.ok a)" '{"states":{"$A":"done","$B":"working"}}' "A leaves: B is admitted"
} | jq -cs .
}
unlimited_steps() {
{
st "$(op a A)" '{"states":{"$A":"open"}}' "A opens"
st "$(op b B)" '{"states":{"$B":"open"}}' "B opens"
st "$(op d D)" '{"states":{"$D":"open"}}' "D opens"
st "$(ck start.ok a)" '{"states":{"$A":"working"}}' "A starts"
st "$(ck start.ok b)" '{"states":{"$A":"working","$B":"working"}}' "B starts beside A with no capacity configured"
st "$(ck start.ok d)" '{"states":{"$A":"working","$B":"working","$D":"working"}}' "D starts beside both: unlimited"
} | jq -cs .
}
scenario() {
  local steps=$1 cap=$2 id=$3
  jq -n --argjson steps "$steps" --arg cap "$cap" --arg id "$id" --argjson n1 "$(need start.ok)" --argjson n2 "$(need park.ok)" --argjson n3 "$(need resume.ok)" --argjson n4 "$(need finish.ok)" '
  {format:"telar.scenario/1",id:$id,title:$id,
   spec:{format:"telar.spec/1",name:"slot-proof",
    schemas:{d:{kind:"struct",fields:{project:{schema:{kind:"string",nonEmpty:true}}}}},
    classes:{ops:{authorizedRoles:["lead"],requires:[],admitsImpossible:false}},
    roles:{lead:{view:"all"}},
    checks:{"start.ok":{input:"d"},"park.ok":{input:"d"},"resume.ok":{input:"d"},"finish.ok":{input:"d"}},
    actions:{},messages:{},root:"p",
    protocols:{p:{states:["open","working","parked","done"],start:"open",final:["done"],data:"d",children:[],slots:{build:["working"]},
      steps:[
       {name:"start",from:"open",to:"working",needs:[$n1,{kind:"slot",slot:"build"}],then:[]},
       {name:"park",from:"working",to:"parked",needs:[$n2],then:[]},
       {name:"resume",from:"parked",to:"working",needs:[$n3,{kind:"slot",slot:"build"}],then:[],bound:{max:5,onLimit:"lead"}},
       {name:"finish",from:"working",to:"done",needs:[$n4],then:[]}]}},
    roster:({seating:{},caps:{},grants:{}} + (if $cap=="" then {} else {slots:{build:($cap|tonumber)}} end))},
   steps:$steps}'
}
drive() {
  local dir=$1 file=$2
  $S installation "$RUN" "$dir" "$file" >/dev/null
  $S in "$RUN" "$dir" "i$dir" init ./installation.mjs >/dev/null
  $S in "$RUN" "$dir" "t$dir" test 2>&1 | grep -E '^(PASSED|FAILED|TESTED|INVALID|error)|^  ' | head -6
}
refused() {
  local label=$1 file=$2 out
  out=$($S installation "$RUN" "x$label" "$file" >/dev/null && $S in "$RUN" "x$label" "i$label" init ./installation.mjs >/dev/null && $S in "$RUN" "x$label" "t$label" test 2>&1)
  if printf '%s' "$out" | grep -q '^TESTED'; then echo "$label: admitted"; else echo "$label: refused"; fi
}
mut() {
  scenario "$(priority_steps | jq -c '.[0:1]')" 1 "proof/c-000843-admit" | jq -c "$1" > "$SCRATCH/$2.scenario.json"
  refused "$2" "$2.scenario.json"
}
hostspec() {
  jq --argjson cap "$1" 'del(.governedBy) | .protocols.p = {states:["open","working","done"],start:"open",final:["done"],data:"d",children:[],slots:{build:["working"]},steps:[{name:"start",from:"open",to:"working",needs:[{kind:"check",check:"ci.green",args:{project:{"$field":"project"}}},{kind:"slot",slot:"build"}],then:[]},{name:"finish",from:"working",to:"done",needs:[{kind:"answer",roles:["lead"],shape:"ans"}],then:[]}]} | .roster.slots={build:$cap}' $F/host.spec.json
}
bodyA() {
  $S build >/dev/null || exit 1
  out=$($S new c843)
  RUN=$(printf '%s\n' "$out" | sed -n 's/^run dir: //p')
  SCRATCH=$(printf '%s\n' "$out" | sed -n 's/^scratch: //p')
  TRAIL="$SCRATCH/xdg-data/telar/fixture/trail.sqlite"
  scenario "$(priority_steps)" 1 "proof/c-000843-slot-priority" > "$SCRATCH/prio.scenario.json"
  echo "priority:"; drive p prio.scenario.json
  scenario "$(unlimited_steps)" "" "proof/c-000843-unlimited" > "$SCRATCH/unl.scenario.json"
  echo "unlimited:"; drive u unl.scenario.json
  echo "admission:"
  scenario "$(priority_steps | jq -c '.[0:1]')" 1 "proof/c-000843-admit" > "$SCRATCH/ok.scenario.json"
  refused valid ok.scenario.json
  mut '.spec.protocols.p.steps[0].needs[1].slot="nope"' undeclared-need
  mut '.spec.roster.slots={build:1,ghost:1}' undeclared-capacity
  mut '.spec.protocols.p.slots.build=["done"]' final-state
  mut '.spec.protocols.p.slots.build=[]' empty-states
  mut '.spec.protocols.p.slots.build=["working","working"]' duplicate-state
  mut '.spec.protocols.p.slots.build=["nowhere"]' unknown-state
  scenario "$(priority_steps | jq -c '.[0:8]')" 1 "proof/c-000843-explore" > "$SCRATCH/ex.scenario.json"
  $S installation "$RUN" ex ex.scenario.json >/dev/null
  $S in "$RUN" ex iex init ./installation.mjs >/dev/null
  $S in "$RUN" ex xr explore --depth 6 --max-states 5000 >/dev/null
  echo "explore:"
  jq -c '{scenario,violations:[.violations[].code]}' "$RUN/xr.stdout"; cat "$RUN/xr.exit"
}
bodyB() {
  $S build >/dev/null || exit 1
  out=$($S new c843h)
  RUN=$(printf '%s\n' "$out" | sed -n 's/^run dir: //p')
  SCRATCH=$(printf '%s\n' "$out" | sed -n 's/^scratch: //p')
  TRAIL="$SCRATCH/xdg-data/telar/fixture/trail.sqlite"
  hostspec 1 > "$SCRATCH/host.spec.json"
  cp $F/host.scenario.json "$SCRATCH/h.scenario.json"
  $S installation "$RUN" h h.scenario.json >/dev/null
  $S in "$RUN" h init init ./installation.mjs >/dev/null
  sed 's|project: "beta" } },|project: "beta" } },\n  { kind: "open", protocol: "p", data: { project: "gamma" } },|' $F/host.settings.js > "$SCRATCH/three.settings.js"
  $S configure "$RUN" h three.settings.js >/dev/null
  $S in "$RUN" h host0 host --once >/dev/null
  touch "$SCRATCH/checks.green"
  $S in "$RUN" h host1 host --once >/dev/null
  occ() { sqlite3 "$TRAIL" "select group_concat(case_id) from (select distinct case_id from facts where kind='step-taken' and json_extract(payload,'\$.to')='working' order by case_id)"; }
  echo "cap1-working:"; occ
  held=$(sqlite3 "$TRAIL" "select group_concat(case_id) from (select case_id from facts where kind='case-opened' and case_id not in (select case_id from facts where kind='step-taken') order by case_id)")
  echo "cap1-held:"; echo "$held"
  first=${held%%,*}
  echo "cap1-held-line:"; $S in "$RUN" h c1 case "$first" 2>&1 | grep -iE 'slot.*build|build.*slot' | grep -oE '[0-9]+/[0-9]+' | head -1
  echo "cap1-refusal-free-replay:"; $S in "$RUN" h r1 replay 2>&1 | grep -oE 'REPLAY_OK [a-z]+'
  hostspec 2 > "$SCRATCH/host.spec.json"
  $S installation "$RUN" h h.scenario.json >/dev/null
  $S in "$RUN" h up update >/dev/null
  $S in "$RUN" h host2 host --once >/dev/null
  echo "cap2-working:"; occ
  echo "cap2-replay:"; $S in "$RUN" h r2 replay 2>&1 | grep -oE 'REPLAY_OK [a-z]+'
  hostspec 1 > "$SCRATCH/host.spec.json"
  $S installation "$RUN" h h.scenario.json >/dev/null
  $S in "$RUN" h up2 update >/dev/null
  $S in "$RUN" h host3 host --once >/dev/null
  echo "cap-lowered-keeps-working:"; occ
  echo "cap-lowered-replay:"; $S in "$RUN" h r3 replay 2>&1 | grep -oE 'REPLAY_OK [a-z]+'
}
case "$SECTION" in
  priority|unlimited|admission|explore) body=bodyA ;;
  host) body=bodyB ;;
  *) echo "unknown section $SECTION"; exit 2 ;;
esac
$body >"$LOG" 2>&1
if [ "$SECTION" = host ]; then cat "$LOG"; exit 0; fi
awk -v s="$SECTION:" '$0==s{on=1;next} /^[a-z0-9-]+:$/{on=0} on' "$LOG"
