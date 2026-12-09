set -u
SECTION=${1:?section}
S=.claude/skills/verify/scripts/verify.sh
LOG=$(mktemp)
BIG=$(head -c 30000 /dev/zero | tr '\0' 'x')
base_spec() {
  jq -n '{format:"telar.spec/1",name:"s3b",
    schemas:{
      d:{kind:"struct",fields:{project:{schema:{kind:"string",nonEmpty:true}},doneWhen:{schema:{kind:"string",nonEmpty:true}}}},
      ans:{kind:"struct",fields:{head:{schema:{kind:"string",nonEmpty:true}}}},
      ck:{kind:"struct",fields:{project:{schema:{kind:"string",nonEmpty:true}}}},
      note:{kind:"struct",fields:{why:{schema:{kind:"string",nonEmpty:true}}}}},
    classes:{ops:{authorizedRoles:["lead"],requires:[],admitsImpossible:false}},
    roles:{lead:{view:"all"}},
    checks:{"ci.green":{input:"ck"}},actions:{},messages:{},root:"p",
    protocols:{p:{states:["open","review","done"],start:"open",final:["done"],data:"d",children:[],
      withdraw:{roles:["lead"],then:[]},
      steps:[
        {name:"finish",from:"open",to:"review",needs:[{kind:"answer",roles:["lead"],shape:"ans"}],then:[]},
        {name:"green",from:"review",to:"done",needs:[{kind:"check",check:"ci.green",args:{project:{"$field":"project"}}}],then:[]},
        {name:"skip",from:"review",to:"done",optional:true,needs:[{kind:"answer",roles:["lead"],shape:"note"}],then:[]}]}},
    roster:{seating:{},caps:{},grants:{}}}'
}
declared() {
  base_spec | jq '
    .protocols.p.display={title:"Ship {{project}} ({{doneWhen}})",fields:["project","doneWhen"],
      sections:[{view:"decisions",args:{case:"$case"},show:["note"],limit:3}]}
    | .roles.lead.brief={p:{fields:["doneWhen"],sections:[{view:"decisions",args:{case:"$case"}}]}}'
}
scn() {
  jq -nc --slurpfile spec "$1" '{format:"telar.scenario/1",id:"proof/c-000673",title:"s3b",spec:$spec[0],steps:[{input:{kind:"open",protocol:"p",data:{project:"alpha",doneWhen:"ship it"},as:"c"},expect:{result:{ok:true},states:{"$c":"open"}}}]}'
}
VIEWS='  if (frame.point === "install:views") return answer({ views: [{name:"decisions",summary:"decisions on a case",args:[{name:"case"}],columns:{case:"case",note:"title",a:"text",b:"text",c:"text",d:"text",e:"text"},show:["case","note"],limit:50,match:[],next:[],examples:[]}], problems: [], sqls: {} });
  if (frame.point === "install:query") return answer({ sql: "SELECT :case AS \"case\", '"'"'chosen-by-lead'"'"' AS note, '"'"'a'"'"' AS a, '"'"'b'"'"' AS b, '"'"'c'"'"' AS c, '"'"'d'"'"' AS d, '"'"'e'"'"' AS e", params: { case: frame.args.args[0] }, args: { case: frame.args.args[0] }, meta: {name:"decisions",summary:"decisions on a case",args:[{name:"case"}],columns:{case:"case",note:"title",a:"text",b:"text",c:"text",d:"text",e:"text"},show:["case","note"],limit:50,match:[],next:[],examples:[]} });
  if (frame.point === "install:query-rows") return answer(frame.args.rows);'
newrun() {
  $S build >/dev/null || exit 1
  out=$($S new "c673$1")
  RUN=$(printf '%s\n' "$out" | sed -n 's/^run dir: //p')
  SCRATCH=$(printf '%s\n' "$out" | sed -n 's/^scratch: //p')
  cp .claude/skills/verify/fixtures/check.sh "$SCRATCH/check.sh" 2>/dev/null
}
lock() {
  local dir=$1
  python3 - "$SCRATCH/$dir/installation.mjs" "$VIEWS" <<'PY'
import sys
p,v=sys.argv[1],sys.argv[2]
s=open(p).read()
k='  if (frame.point === "install:admit")'
s=s.replace(k,v+"\n"+k,1)
open(p,'w').write(s)
PY
}
mk() {
  local dir=$1 spec=$2 settings=$3
  jq -c . "$spec" >/dev/null || return 1
  scn "$spec" > "$SCRATCH/$dir.scenario.json"
  $S installation "$RUN" "$dir" "$dir.scenario.json" >/dev/null
  lock "$dir"
  $S in "$RUN" "$dir" "init$dir" init ./installation.mjs >/dev/null
  [ -n "$settings" ] && $S configure "$RUN" "$dir" "$settings" >/dev/null
  return 0
}
SETTINGS() {
  local n=${1:-1} doneWhen=${2:-ship it}
  {
    echo "initialCases: ["
    for i in $(seq 1 "$n"); do
      jq -nc --arg p "alpha$i" --arg d "$doneWhen" '"  { kind: \"open\", protocol: \"p\", data: { project: \"" + $p + "\", doneWhen: \"" + $d + "\" } },"' -r
    done
    echo "],"
    echo 'seating: { runner: "fixture/runner/stub/1", roles: { lead: { binding: "all" } } },'
    echo 'checks: { command: ["@SCRATCH@/check.sh"] },'
  } > "$SCRATCH/settings.js"
  echo settings.js
}
verdict() {
  local label=$1 dir=$2 spec=$3
  newdir=$dir
  if mk "$dir" "$spec" "" && $S in "$RUN" "$dir" "chk$dir" check >/dev/null 2>&1 && grep -q '^CHECKED' "$RUN/chk$dir.stdout"; then
    echo "$label: admitted"
  else
    echo "$label: refused"
  fi
}
secure() { $S in "$RUN" "$1" "h$1" host --once >/dev/null 2>&1; }
SEAT=fixture/s-000001
yn() { if [ "${1:-0}" -ge 1 ] 2>/dev/null; then echo yes; else echo no; fi; }
as_seat() { VERIFY_SEAT=$SEAT $S in "$RUN" "$1" "$2" "${@:3}" >/dev/null 2>&1; [ "$(tr -d '[:space:]' < "$RUN/$2.exit" 2>/dev/null)" = 0 ] && cat "$RUN/$2.stdout"; }

sec_admit() {
  newrun a
  declared > "$SCRATCH/ok.json"
  verdict valid-declared ok "$SCRATCH/ok.json"
  base_spec > "$SCRATCH/plain.json"
  verdict no-display-no-brief plain "$SCRATCH/plain.json"
  base_spec | jq '.roles.lead.brief=["you","owes"]' > "$SCRATCH/arr.json"
  verdict array-brief arr "$SCRATCH/arr.json"
  m() { declared | jq "$2" > "$SCRATCH/$1.json"; verdict "$1" "$1" "$SCRATCH/$1.json"; }
  m title-unknown-placeholder '.protocols.p.display.title="Ship {{ghost}}"'
  m display-field-unknown '.protocols.p.display.fields=["project","ghost"]'
  m display-field-duplicate '.protocols.p.display.fields=["project","project"]'
  m brief-protocol-unknown '.roles.lead.brief={ghost:{fields:["doneWhen"],sections:[]}}'
  m brief-field-unknown '.roles.lead.brief.p.fields=["ghost"]'
  m section-show-five '.protocols.p.display.sections[0].show=["case","note","a","b","c"]'
  m section-show-duplicate '.protocols.p.display.sections[0].show=["note","note"]'
  m section-show-empty '.protocols.p.display.sections[0].show=[]'
  m section-limit-zero '.protocols.p.display.sections[0].limit=0'
  m section-arg-field-unknown '.protocols.p.display.sections[0].args.case={"$field":"ghost"}'
  m section-view-unknown '.protocols.p.display.sections[0].view="ghost"'
  m section-arg-unknown '.protocols.p.display.sections[0].args={bogus:"$case"}'
  m section-show-column-unknown '.protocols.p.display.sections[0].show=["ghost"]'
}
sec_hash() {
  newrun h
  hashof() { sed -n 's/^CHECKED [a-z0-9-]* (.*cases \([0-9a-f]*\))$/\1/p' "$RUN/chk$1.stdout"; }
  base_spec > "$SCRATCH/plain.json"; verdict plain plain "$SCRATCH/plain.json" >/dev/null
  echo "plain-cases-hash: $(hashof plain)"
  base_spec | jq '.roles.lead.brief=["you","owes"]' > "$SCRATCH/arr.json"; verdict arr arr "$SCRATCH/arr.json" >/dev/null
  echo "array-brief-cases-hash: $(hashof arr)"
  declared > "$SCRATCH/dec.json"; verdict dec dec "$SCRATCH/dec.json" >/dev/null
  d=$(hashof dec); p=$(hashof plain)
  if [ -n "$d" ] && [ "$d" != "$p" ]; then echo "declared-hash-differs: yes"; else echo "declared-hash-differs: no"; fi
  newrun h2
  base_spec | jq '.roles.lead.brief=["you","owes"]' > "$SCRATCH/arr.json"
  mk arr "$SCRATCH/arr.json" "$(SETTINGS 1)" >/dev/null
  secure arr
  echo "array-brief-replay: $($S in "$RUN" arr rp replay 2>&1 | grep -oE 'REPLAY_OK [a-z]+')"
  newrun h3
  declared > "$SCRATCH/dec.json"
  mk dec "$SCRATCH/dec.json" "$(SETTINGS 1)" >/dev/null
  secure dec
  echo "declared-replay: $($S in "$RUN" dec rp2 replay 2>&1 | grep -oE 'REPLAY_OK [a-z]+')"
}
sec_case() {
  newrun c
  declared > "$SCRATCH/dec.json"; mk dec "$SCRATCH/dec.json" "$(SETTINGS 1)" >/dev/null; secure dec
  $S in "$RUN" dec c1 case c-000001 --json >/dev/null 2>&1
  echo "declared-title: $(jq -r '[.title,.titleSource]|join(" | ")' "$RUN/c1.stdout" 2>/dev/null)"
  echo "declared-fields-order: $(jq -c '.fields' "$RUN/c1.stdout" 2>/dev/null)"
  $S in "$RUN" dec c2 cases --json >/dev/null 2>&1
  echo "cases-title: $(jq -r '.rows[0].title' "$RUN/c2.stdout" 2>/dev/null)"
  $S in "$RUN" dec c3 case c-000001 >/dev/null 2>&1
  echo "case-text-has-title: $(yn "$(grep -c 'Ship alpha1 (ship it)' "$RUN/c3.stdout")")"
  echo "case-text-has-section: $(yn "$(grep -c 'chosen-by-lead' "$RUN/c3.stdout")")"
  newrun c2
  base_spec > "$SCRATCH/plain.json"; mk plain "$SCRATCH/plain.json" "$(SETTINGS 1)" >/dev/null; secure plain
  $S in "$RUN" plain c4 case c-000001 --json >/dev/null 2>&1
  echo "undeclared-title: $(jq -r '[.title,.titleSource]|join(" | ")' "$RUN/c4.stdout" 2>/dev/null)"
}
sec_wide() {
  newrun w
  base_spec > "$SCRATCH/plain.json"; mk plain "$SCRATCH/plain.json" "$(SETTINGS 6)" >/dev/null; secure plain
  $S in "$RUN" plain w1 cases --limit 3 --json >/dev/null 2>&1
  echo "wide-keeps-limit: $(jq -r '.wideCommand' "$RUN/w1.stdout" | grep -c -- '--limit 3')"
  echo "wide-adds-wide: $(jq -r '.wideCommand' "$RUN/w1.stdout" | grep -c -- '--wide')"
  echo "overflow-forces-zero: $(jq -r '.overflow.command' "$RUN/w1.stdout" | grep -c -- '--limit 0')"
  $S in "$RUN" plain w2 cases --json >/dev/null 2>&1
  echo "default-wide-has-no-limit: $(jq -r '.wideCommand' "$RUN/w2.stdout" | grep -c -- '--limit')"
}
sec_show() {
  newrun s
  declared > "$SCRATCH/dec.json"; mk dec "$SCRATCH/dec.json" "$(SETTINGS 1 "$BIG ENDMARK")" >/dev/null; secure dec
  txt=$(as_seat dec t1 show)
  echo "default-is-text-not-json: $([ -n "$txt" ] && [ "$(printf '%s' "$txt" | head -c1)" != "{" ] && echo yes || echo no)"
  echo "default-under-8kb: $([ "$(printf '%s' "$txt" | wc -c)" -le 8192 ] && [ -n "$txt" ] && echo yes || echo no)"
  echo "names-case: $(yn "$(printf '%s' "$txt" | grep -c 'c-000001')")"
  echo "names-answer-command: $(yn "$(printf '%s' "$txt" | grep -c 'telar answer c-000001')")"
  echo "default-truncates-long-field: $([ -n "$txt" ] && [ "$(printf '%s' "$txt" | grep -c ENDMARK)" = 0 ] && echo yes || echo no)"
  echo "has-section-row: $(yn "$(printf '%s' "$txt" | grep -c 'chosen-by-lead')")"
  full=$(as_seat dec t2 show --full --no-pager)
  echo "full-not-smaller-than-default: $([ "$(printf '%s' "$full" | wc -c)" -ge "$(printf '%s' "$txt" | wc -c)" ] && [ -n "$full" ] && echo yes || echo no)"
  js=$(as_seat dec t3 show --json)
  echo "json-format: $(printf '%s' "$js" | jq -r .format 2>/dev/null)"
  echo "json-digest-string: $(printf '%s' "$js" | jq -r '.digest|type' 2>/dev/null)"
  echo "json-debt: $(printf '%s' "$js" | jq -c '[.debts[]|{case,shape}]' 2>/dev/null)"
  echo "json-has-section: $(yn "$(printf '%s' "$js" | grep -c 'chosen-by-lead')")"
}
sec_optional() {
  newrun o
  declared > "$SCRATCH/dec.json"; mk dec "$SCRATCH/dec.json" "$(SETTINGS 1)" >/dev/null; secure dec
  js=$(as_seat dec o1 show --json)
  d1=$(printf '%s' "$js" | jq -r .digest)
  echo "open-optional: $(printf '%s' "$js" | jq -c '[.optionalSteps[]|.step]|sort' 2>/dev/null)"
  echo "open-debts: $(printf '%s' "$js" | jq -c '[.debts[]|.case]' 2>/dev/null)"
  echo "open-optional-commands: $(printf '%s' "$js" | jq -c '[.optionalSteps[]|(.command|test("^telar (answer|withdraw) c-000001"))]|all' 2>/dev/null)"
  echo "optional-fields: $(printf '%s' "$js" | jq -c '.optionalSteps[0]|has("role") and has("case") and has("step") and has("command")' 2>/dev/null)"
  echo "digest-stable-on-repeat: $([ -n "$d1" ] && [ "$d1" = "$(as_seat dec o1b show --json | jq -r .digest)" ] && echo yes || echo no)"
  printf '{"head":"abc"}' > "$SCRATCH/dec/ans.json"
  VERIFY_SEAT=$SEAT $S in "$RUN" dec oa answer c-000001 ans.json >/dev/null 2>&1
  js2=$(as_seat dec o2 show --json)
  d2=$(printf '%s' "$js2" | jq -r .digest)
  echo "review-debts: $(printf '%s' "$js2" | jq -c '[.debts[]|.case]' 2>/dev/null)"
  echo "review-optional: $(printf '%s' "$js2" | jq -c '[.optionalSteps[]|.step]|sort' 2>/dev/null)"
  echo "digest-changes-when-debt-paid: $([ -n "$d1" ] && [ "$d1" != "$d2" ] && echo yes || echo no)"
  touch "$SCRATCH/checks.green"; secure dec; secure dec
  js3=$(as_seat dec o3 show --json)
  d3=$(printf '%s' "$js3" | jq -r .digest)
  echo "done-optional: $(printf '%s' "$js3" | jq -c '[.optionalSteps[]?]|length' 2>/dev/null)"
  echo "digest-ignores-optional-steps: $([ -n "$d2" ] && [ "$d2" = "$d3" ] && echo yes || echo no)"
  txt=$(as_seat dec o4 show)
  echo "empty-under-1kb: $([ -n "$txt" ] && [ "$(printf '%s' "$txt" | wc -c)" -le 1024 ] && echo yes || echo no)"
  echo "empty-says-nothing-waits: $(yn "$(printf '%s' "$txt" | grep -c 'nothing waits on lead s-000001 in fixture')")"
}
sec_nojs() {
  newrun j
  base_spec > "$SCRATCH/plain.json"; mk plain "$SCRATCH/plain.json" "$(SETTINGS 1)" >/dev/null; secure plain
  echo "ok-before-tamper: $(yn "$(as_seat plain j0 show | grep -c 'c-000001')")"
  echo '// tampered' >> "$SCRATCH/plain/installation.mjs"
  txt=$(as_seat plain j1 show)
  echo "no-sections-lists-case: $(yn "$(printf '%s' "$txt" | grep -c 'c-000001')")"
  echo "no-sections-skips-js: $([ "$(grep -c 'INSTALLATION_HASH_MISMATCH' "$RUN/j1.stdout")" = 0 ] && echo yes || echo no)"
  newrun j2
  declared > "$SCRATCH/dec.json"; mk dec "$SCRATCH/dec.json" "$(SETTINGS 1)" >/dev/null; secure dec
  echo '// tampered' >> "$SCRATCH/dec/installation.mjs"
  as_seat dec j2 show >/dev/null
  echo "sections-load-js: $(yn "$(grep -c 'INSTALLATION_HASH_MISMATCH' "$RUN/j2.stdout")")"
}
sec_code() {
  echo "show-v1-seat-dump-deleted: $([ "$(rg -l 'fn seat_view' crates/telar-cli/src 2>/dev/null | wc -l | tr -d ' ')" = 0 ] && echo yes || echo no)"
  echo "powers-read-types-kept: $(rg -c 'export (type|interface) (ShowCase|ShowSeat|ShowSeatBinding)\b' packages/telar/src/show.ts | tr -d ' ')"
  echo "show-v2-schema-title: $(jq -r '.title' docs/design/telar.show.v2.schema.json 2>/dev/null)"
  echo "spec-schema-declares-display: $(jq -r '[.. | objects | select(has("display"))] | length > 0' docs/design/telar.spec.v1.schema.json 2>/dev/null)"
  bad=0
  for p in .claude/skills/core-formal/mutants/*.patch; do git apply --check "$p" >/dev/null 2>&1 || { bad=1; echo "patch-fails: $p"; }; done
  echo "core-formal-mutants-apply: $([ $bad = 0 ] && echo yes || echo no)"
  echo "docs-spec-core-covers-display-and-brief: $(grep -q 'display' docs/reference/spec-core.md && grep -q 'sections' docs/reference/spec-core.md && echo yes || echo no)"
  echo "docs-cli-covers-show-2: $(grep -q 'telar.show/2' docs/reference/cli.md && echo yes || echo no)"
  echo "docs-checks: $(pnpm --dir packages/telar docs:check >/dev/null 2>&1 && echo ok || echo failed)"
}
sec_gate() {
  just check >/dev/null 2>&1
  echo "just-check-exit: $?"
}
case "$SECTION" in
  admit) body=sec_admit ;; hash) body=sec_hash ;; case) body=sec_case ;; wide) body=sec_wide ;;
  show) body=sec_show ;; optional) body=sec_optional ;; nojs) body=sec_nojs ;; code) body=sec_code ;; gate) body=sec_gate ;;
  *) echo "unknown section $SECTION"; exit 2 ;;
esac
$body >"$LOG" 2>&1
cat "$LOG"
