set -euo pipefail
S=$PWD/.claude/skills/verify/scripts/verify.sh
which_check=$1
$S build >/dev/null
out=$($S new "c547-$which_check")
RUN=$(echo "$out" | sed -n 's/^run dir: //p'); SC=$(echo "$out" | sed -n 's/^scratch: //p')
run() { name=$1; dir=$2; shift 2; $S in "$RUN" "$dir" "$name" "$@" >/dev/null; cat "$RUN/$name.stdout" "$RUN/$name.stderr"; }
cd "$SC"
cp explore/bound-hold.spec.json base.spec.json
jq '.schemas.empty.fields.note={"schema":{"kind":"string","nonEmpty":true},"optional":true}' base.spec.json > ok.spec.json
jq '.protocols.loop|=(.states=["begin","done"]|.start="begin"|.steps|=map(if .from=="open" then .from="begin" else . end|if .to=="open" then .to="begin" else . end))' base.spec.json > nostate.spec.json
jq '.schemas.empty={"kind":"struct","fields":{"owner":{"schema":{"kind":"string","nonEmpty":true}}}}' base.spec.json > baddata.spec.json
sc() {
jq -n --arg id "proof/$1" --slurpfile s "$2.spec.json" --argjson n "$3" '{format:"telar.scenario/1",id:$id,title:$id,spec:"base.spec.json",steps:[
 {input:{kind:"bind-seat",binding:"all",role:"lead",as:"l"}},
 {input:{kind:"open",protocol:"loop",data:{},as:"c1"}},
 {input:{kind:"answer",case:"$c1",seat:"$l",payload:{_tag:"Again"}}},
 {input:{kind:"adopt",spec:$s[0]},expect:{trail:{scope:"all",counts:[{match:{kind:"case-moved"},equals:$n}]},states:{"$c1":"open"}}}]}' > "$1.scenario.json"
}
case $which_check in
scenarios)
  sc move-compatible ok 1
  jq '.steps+=[
   {input:{kind:"answer",case:"$c1",seat:"$l",payload:{_tag:"Again"}},expect:{result:{ok:false,code:"BOUND_REACHED"}}},
   {input:{kind:"open",protocol:"loop",data:{},as:"c2"},expect:{trail:{scope:"all",counts:[{match:{kind:"case-moved"},equals:1}]}}},
   {input:{kind:"answer",case:"$c1",seat:"$l",payload:{_tag:"Hold",rationale:"one more round"}}},
   {input:{kind:"answer",case:"$c1",seat:"$l",payload:{_tag:"Finish"}},expect:{states:{"$c1":"done"}}}]' move-compatible.scenario.json > x && mv x move-compatible.scenario.json
  sc stay-state-gone nostate 0; sc stay-data-invalid baddata 0
  $S installation "$RUN" a move-compatible.scenario.json stay-state-gone.scenario.json stay-data-invalid.scenario.json >/dev/null
  run init a init ./installation.mjs >/dev/null
  run test a test ;;
host-*)
  jq 'del(.governedBy)' host.spec.json > h1.spec.json
  jq 'del(.governedBy)|.schemas.d.fields.note={"schema":{"kind":"string","nonEmpty":true},"optional":true}' host.spec.json > h2.spec.json
  jq 'del(.governedBy)|.schemas.d.fields.owner={"schema":{"kind":"string","nonEmpty":true}}' host.spec.json > h4.spec.json
  for v in h1 h2 h4; do jq --arg s "./$v.spec.json" '.spec=$s|.id="proof/\($s)"' host.scenario.json > $v.scenario.json; done
  cd - >/dev/null
  $S installation "$RUN" g h1.scenario.json >/dev/null
  run init g init ./installation.mjs >/dev/null
  $S configure "$RUN" g host.settings.js >/dev/null
  run host1 g host --once >/dev/null
  if [ "$which_check" = host-move ]; then nxt=h2; else nxt=h4; fi
  $S installation "$RUN" g $nxt.scenario.json >/dev/null
  run update g update >/dev/null
  run check g check >/dev/null || true
  run host2 g host --once >/dev/null
  run status g status >/dev/null
  run replay g replay >/dev/null
  echo "moved facts: $($S trail "$RUN" fixture | grep -c 'case-moved' || true)"
  grep -c REPLAY_OK "$RUN/replay.stdout" | sed 's/^/replay ok lines: /'
  for w in check status; do
    f=$RUN/$w.stdout
    for c in c-000001 c-000002; do
      if grep -i "$c" "$f" | grep -qiE 'data|owner|schema|invalid|pinned'; then echo "$w lists $c with a reason"; else echo "$w does not list $c with a reason"; fi
    done
  done ;;
esac
