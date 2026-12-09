set -u
SECTION=${1:?section}
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"

static_sections() {
  case "$SECTION" in
    deleted)
      echo "old-api-left: $(rg -l 'defineQuery|checkQuery|QueryFixture|bindQuery|decodeQueryRows|render_query_all_table' packages/telar/src crates docs/reference docs/guides 2>/dev/null | wc -l | tr -d ' ')"
      echo "defineView-in-reference: $(rg -l 'defineView' docs/reference | wc -l | tr -d ' ' | sed 's/^0$/none/;s/^[1-9][0-9]*$/some/')"
      test -f docs/design/telar.view.v1.schema.json && echo "schema: present" || echo "schema: missing"
      jq -r '.properties.format.const // "none"' docs/design/telar.view.v1.schema.json 2>/dev/null || echo "format: none"
      return 0 ;;
    mutants)
      cargo test -p telar-view --locked -q -- --list 2>/dev/null | rg -c ': test$' >/dev/null
      n=$(cargo test -p telar-view --locked -q -- --list 2>/dev/null | rg -c 'mutant')
      echo "mutant-tests-at-least-6: $([ "${n:-0}" -ge 6 ] && echo yes || echo no)"
      r=$(cargo test -p telar-view --locked mutant 2>&1 | rg '^test result' | head -1)
      echo "mutants-run: $(printf '%s' "$r" | rg -o '[0-9]+ passed; [0-9]+ failed' | sed -E 's/^([0-9]+) passed; 0 failed$/passed/;s/^[0-9]+ passed; [1-9][0-9]* failed$/failed/')"
      return 0 ;;
    vitest)
      (cd packages/telar && pnpm exec vitest run tests/proof-c-000672.test.ts 2>&1 | rg -o 'Tests +[0-9]+ passed \([0-9]+\)|Tests +[0-9]+ failed|no tests' | head -1)
      return 0 ;;
  esac
  return 1
}
static_sections && exit 0

cargo build --locked -q -p telar-cli >/dev/null 2>&1 || { echo "BUILD_FAILED"; exit 1; }
TARGET=$(cargo metadata --format-version 1 --no-deps --locked 2>/dev/null | jq -r .target_directory)
BIN="${CARGO_TARGET_DIR:-$TARGET}/debug/telar"
W=$(mktemp -d "$(cd "${TMPDIR:-/tmp}" && pwd -P)/proof-c672.XXXXXX")
trap "[ -n \"\${KEEP:-}\" ] || rm -rf \"\$W\"" EXIT
export XDG_CONFIG_HOME="$W/cfg" XDG_DATA_HOME="$W/data" XDG_STATE_HOME="$W/state"
mkdir -p "$W/team"
tl() { (cd "$W/team" && env -i PATH=/usr/bin:/bin:/opt/homebrew/bin XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" XDG_STATE_HOME="$XDG_STATE_HOME" "$BIN" "$@"); }
run() { OUT=$(tl "$@" 2>&1); EC=$?; }

COLUMNS_DEF='id: "id", title: "title", body: "text", at: "time", took: "duration", cost: "money", n: "count", share: "ratio", url: "link", refs: "refs", state: "state", raw: "json"'
SHOW_DEF='"id", "title", "at", "state"'
MATCH_DEF='"title", "body"'
EXAMPLES_DEF='"telar query items", "telar query items --fields id,body"'
EXTRA_IMPORT=''
EXTRA_VIEWS=''
EXTRA_NAMES=''
BAD_VIEW=''

install() {
  cat > "$W/team/installation.ts" <<TS
import { scenario } from "telar/scenario";
import { defineClass, defineInstallation, defineView, fields, installation, protocol, role, step, type StandardSchema } from "telar/spec";
$EXTRA_IMPORT
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const passthrough: StandardSchema<unknown> = { "~standard": { version: 1, vendor: "acme", validate: (value) => ({ value }) } };
const text: StandardSchema<string> = { "~standard": { version: 1, vendor: "acme", validate: (value) => (typeof value === "string" && value.length > 0 ? { value } : { issues: [{ message: "non-empty" }] }) } };
const itemRow = { "~standard": { version: 1, vendor: "acme", validate: (value: unknown) => {
  const r = { ...(value as Record<string, unknown>) };
  if (typeof r.refs === "string") r.refs = JSON.parse(r.refs);
  if (typeof r.raw === "string") r.raw = JSON.parse(r.raw);
  return { value: r };
} } } as never;
const items = defineView({
  name: "items",
  summary: "Proof items with every column role",
  sql: \`WITH items(id, title, body, at, took, cost, n, share, url, refs, state, raw) AS (VALUES
    ('i1', 'Alpha release notes', 'short', '2026-12-08T10:00:00Z', 423000, 1.23, 3, 0.625, 'https://example.com/i1', '[{"kind":"file","id":"a"},{"kind":"case","id":"c-000001"}]', 'open', '{"k":1}'),
    ('i2', 'Beta ' || substr(replace(hex(zeroblob(100)), '0', 'y'), 1, 200), substr(replace(hex(zeroblob(1000)), '0', 'x'), 1, 2000), '2026-12-07T10:00:00Z', 61000, NULL, 12, 0.5, 'https://example.com/i2', '[]', 'done', '{"k":2}'),
    ('i3', 'Gamma alpha follow-up', 'plain', '2026-12-04T10:00:00Z', 5000, 0.5, 7, 1.0, 'https://example.com/i3', '[]', 'open', '{"k":3}'),
    ('i4', 'Delta', 'mentions ALPHA in text', '2026-12-02T10:00:00Z', 3600000, 10, 0, 0.0, 'https://example.com/i4', '[]', 'open', '{"k":4}'),
    ('i5', 'Epsilon', 'plain', '2026-12-01T10:00:00Z', 1000, 2.5, 1, 0.25, 'https://example.com/i5', '[]', 'alpha-state', '{"k":5}'),
    ('i6', 'Zeta title', 'plain', '2026-11-20T10:00:00Z', 2000, 0.01, 2, 0.75, 'https://example.com/i6', '[]', 'open', '{"k":6}'))
    SELECT * FROM items ORDER BY id\`,
  row: itemRow,
  columns: { $COLUMNS_DEF },
  show: [$SHOW_DEF],
  match: [$MATCH_DEF],
  examples: [$EXAMPLES_DEF],
});
const plain = defineView({
  name: "plain",
  summary: "A view with no time and no match columns",
  sql: "SELECT 'p1' AS id, 'Plain' AS title",
  row: passthrough as never,
  columns: { id: "id", title: "title" },
  show: ["id", "title"],
});
const echo = defineView({
  name: "echo",
  summary: "Echo one word",
  args: { word: { schema: text, description: "a word to echo" } },
  sql: "SELECT :word AS id, 'Echo of ' || :word AS title",
  row: passthrough as never,
  columns: { id: "id", title: "title" },
  show: ["id", "title"],
  examples: ["telar query echo hello"],
});
$EXTRA_VIEWS
$BAD_VIEW
const once = protocol("once", { data: fields({}), states: ["open", "done"], start: "open", final: ["done"], steps: [step("run", { from: "open", to: "done", then: [] })] });
export const acme = defineInstallation({ name: "acme", views: [items, plain, echo$EXTRA_NAMES],
  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: once, protocols: [once], roster: { seating: {}, caps: {}, grants: {} } }),
  test: (_cfg, spec) => [
    { scenario: scenario({ id: "acme/views-both-ways", title: "views render both ways", spec, world: { clockStart: "2026-01-01T00:00:00Z" } }).open("\$t", { protocol: once, data: {} }, { expect: { states: { \$t: "done" } } }).build() },
  ],
});
export const { declare, call } = acme;
TS
}
config() {
  cat > "$W/team/telar.config.ts" <<TS
import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { roles: { worker: { manual: true } } }, initialCases: [{ kind: "open", protocol: "once", data: {} }] } as never);
TS
}
boot() {
  rm -f "$W/team/telar.config.ts" "$W/team/telar.lock"
  install
  tl init ./installation.ts >/dev/null 2>&1
  config
  tl host --once >/dev/null 2>&1
}
has() { printf '%s\n' "$OUT" | grep -qE -- "$1" && echo yes || echo no; }
lacks() { printf '%s\n' "$OUT" | grep -qE -- "$1" && echo no || echo yes; }

boot

control() {
  boot
  run check
  echo "control-check: $([ "$EC" -eq 0 ] && printf '%s' "$OUT" | grep -q '^CHECKED acme' && echo ok || echo "failed(exit=$EC)")"
}

refused_mentioning() {
  want=$1
  [ "$EC" -ne 0 ] && printf '%s\n' "$OUT" | grep -q -- "$want" && echo refused || echo "not-refused(exit=$EC)"
}

case "$SECTION" in
  list)
    run query
    echo "exit: $EC"
    echo "header: $(has '^NAME +SUMMARY')"
    echo "items: $(has '^items +Proof items with every column role$')"
    echo "plain: $(has '^plain +A view with no time and no match columns$')"
    echo "echo: $(has '^echo +Echo one word$')"
    echo "raw-json-absent: $(lacks '"rows"')" ;;
  json)
    run query items --json
    echo "exit: $EC"
    printf '%s' "$OUT" | jq -r '"format=\(.format) view=\(.view) total=\(.total) rows=\(.rows|length) first=\(.rows[0].id) limit=\(.limit)"' 2>&1
    printf '%s' "$OUT" | jq -r '.columns | "roles=\([.id,.title,.body,.at,.took,.cost,.n,.share,.url,.refs,.state,.raw]|join(","))"' 2>&1
    printf '%s' "$OUT" | jq -r '.rows[0] | "took=\(.took) cost=\(.cost) n=\(.n) share=\(.share) at=\(.at) refs=\(.refs|length) raw=\(.raw|tojson)"' 2>&1
    printf '%s' "$OUT" | jq -r '.rows[1] | "cost-null=\(.cost == null) title-len=\(.title|length) body-len=\(.body|length)"' 2>&1 ;;
  text-default)
    run query items
    echo "exit: $EC"
    echo "id-title-at-state-header: $(has '^ *ID +TITLE +AT +STATE|^ *ID +TITLE +TIME +STATE')"
    echo "hidden-footer: $(has '^hidden:.*body')"
    echo "body-text-hidden: $(lacks 'xxxxxxxx|mentions ALPHA')"
    echo "json-value-absent: $(lacks '"k"|\{"k')"
    echo "count-line: $(has '6 of 6|of 6')"
    echo "no-rows-envelope: $(lacks '"query"|"rows"')" ;;
  roles)
    run query items --fields id,took,cost,n,share,refs,url
    echo "exit: $EC"
    echo "duration: $(has '7m 03s')"
    echo "money: $(has '\$1\.23')"
    echo "money-null: $(has 'unknown')"
    echo "money-cents: $(has '\$0\.01')"
    echo "ratio: $(has '62\.5%')"
    echo "ratio-whole: $(has '100\.0%')"
    echo "refs: $(has '2 refs: file, case')"
    echo "link-url: $(has 'https://example\.com/i1')"
    echo "json-col-absent: $(lacks '"k"')"
    run query items --fields id,at
    echo "time-not-raw-iso: $(lacks 'T10:00:00Z')" ;;
  text-roles)
    run query items --fields id,body
    echo "exit: $EC"
    echo "body-not-whole: $(lacks '(x{250}){8}')"
    echo "body-preview-shown: $(has 'x{20}')"
    echo "body-size: $(has '2,?000')"
    run query items --fields id,raw
    echo "json-col-exit-and-no-leak: $(lacks '"k"|\{"k')"
    run query items --fields id,title
    echo "title-short-whole: $(has 'Alpha release notes')"
    echo "title-marker-or-whole: $(has '…|y{200}')" ;;
  fields-unknown)
    run query items --fields id,bdoy
    echo "exit-nonzero: $([ "$EC" -ne 0 ] && echo yes || echo no)"
    echo "names-typo: $(has 'bdoy')"
    echo "suggests-body: $(has 'body')"
    run query items --fields id,bdoy --json
    echo "json-error-exit-nonzero: $([ "$EC" -ne 0 ] && echo yes || echo no)"
    echo "json-error-parses: $(printf '%s' "$OUT" | jq -e '.error' >/dev/null 2>&1 && echo yes || echo no)" ;;
  limit)
    run query items --limit 2 --json
    printf '%s' "$OUT" | jq -r '"rows=\(.rows|length) total=\(.total) limit=\(.limit) ids=\([.rows[].id]|join(","))"' 2>&1
    run query items --limit 2
    echo "overflow-line: $(has '2 of 6')" ;;
  match)
    run query items --match alpha --json
    printf '%s' "$OUT" | jq -r '"ids=\([.rows[].id]|join(","))"' 2>&1
    run query items --match ALPHA --json
    printf '%s' "$OUT" | jq -r '"upper-ids=\([.rows[].id]|join(","))"' 2>&1
    run query items --match alpha-state --json
    printf '%s' "$OUT" | jq -r '"non-match-column-ids=\([.rows[].id]|join(","))"' 2>&1
    run query items --match alpha
    echo "text-excludes-unmatched: $(lacks 'Epsilon|Zeta title')" ;;
  since)
    run query items --since 2026-12-05T00:00:00Z --json
    printf '%s' "$OUT" | jq -r '"iso-ids=\([.rows[].id]|join(","))"' 2>&1
    run query items --since 1h --json
    printf '%s' "$OUT" | jq -r '"duration-ids=\([.rows[].id]|join(","))"' 2>&1 ;;
  filter-refusals)
    run query plain --since 1d
    echo "no-time-column: $(refused_mentioning NO_TIME_COLUMN)"
    run query plain --match x
    echo "no-match-columns: $(refused_mentioning NO_MATCH_COLUMNS)" ;;
  help)
    run query items --help
    echo "exit: $EC"
    echo "summary: $(has 'Proof items with every column role')"
    echo "columns-listed: $(has 'refs')"
    echo "json-only-marked: $(printf '%s\n' "$OUT" | grep -E '(^|[^a-z])raw' | grep -qiE 'json' && echo yes || echo no)"
    echo "examples: $(has 'telar query items --fields id,body')"
    echo "flags: $(printf '%s\n' "$OUT" | grep -qE -- '--fields' && printf '%s\n' "$OUT" | grep -qE -- '--match' && printf '%s\n' "$OUT" | grep -qE -- '--limit' && printf '%s\n' "$OUT" | grep -qE -- '--since' && echo yes || echo no)"
    run query echo --help
    echo "arg-listed: $(has 'word')"
    echo "arg-description: $(has 'a word to echo')"
    echo "arg-example: $(has 'telar query echo hello')"
    run query echo hello --json
    printf '%s' "$OUT" | jq -r '"echo-view=\(.view) args-has-hello=\(.args|tostring|contains("hello")) first=\(.rows[0].id)"' 2>&1 ;;
  empty-next)
    EXTRA_IMPORT='import { guide } from "telar/spec";'
    EXTRA_VIEWS='const nothing = defineView({
  name: "nothing",
  summary: "No rows for a word",
  args: { word: { schema: text, description: "a word" } },
  sql: "SELECT :word AS id, 1 AS title WHERE 0",
  row: passthrough as never,
  columns: { id: "id", title: "title" },
  show: ["id", "title"],
  empty: guide`no rows for ${"word"} yet`,
  next: ["telar query echo <word>"],
  examples: ["telar query nothing foo"],
});'
    EXTRA_NAMES=', nothing'
    boot
    run query nothing foo
    echo "exit: $EC"
    echo "empty-line: $(has 'no rows for foo yet')"
    echo "next-carries-arg: $(has 'telar query echo foo')"
    run query nothing foo --json
    printf '%s' "$OUT" | jq -r '"total=\(.total) rows=\(.rows|length)"' 2>&1
    EXTRA_VIEWS="${EXTRA_VIEWS//<word>/<nope>}"
    boot
    run check
    echo "next-unknown-arg-refused: $(refused_mentioning nope)" ;;
  check-good)
    run check
    echo "exit: $EC"
    echo "checked: $(has '^CHECKED acme') " ;;
  admit-*)
    case "$SECTION" in
      admit-missing-role)
        control
        COLUMNS_DEF='id: "id", title: "title", body: "text", at: "time", took: "duration", cost: "money", n: "count", url: "link", refs: "refs", state: "state", raw: "json"'
        boot
        run check; c1=$EC; o1=$OUT
        run query items; c2=$EC; o2=$OUT
        run test; c3=$EC; o3=$OUT
        any=no
        { [ "$c1" -ne 0 ] && printf '%s' "$o1" | grep -q share; } && any=yes
        { [ "$c2" -ne 0 ] && printf '%s' "$o2" | grep -q share; } && any=yes
        echo "check-or-query-refuses-and-names-share: $any"
        echo "test-refuses-and-names-share: $([ "$c3" -ne 0 ] && printf '%s' "$o3" | grep -q share && echo yes || echo no)"
        : ;;
      admit-show-five)
        control; SHOW_DEF='"id", "title", "at", "state", "n"'; boot; run check; echo "refused: $(refused_mentioning show)" ;;
      admit-show-no-title)
        control; SHOW_DEF='"at", "state"'; boot; run check; echo "refused: $(refused_mentioning show)" ;;
      admit-show-json)
        control; SHOW_DEF='"id", "raw"'; boot; run check; echo "refused: $(refused_mentioning raw)" ;;
      admit-match-state)
        control; MATCH_DEF='"state"'; boot; run check; echo "refused: $(refused_mentioning state)" ;;
      admit-example)
        control; EXAMPLES_DEF='"ls -la"'; boot; run check; echo "refused: $(refused_mentioning 'ls -la')" ;;
    esac ;;
  test-green)
    run test
    echo "exit: $EC"
    echo "tested: $(has '^TESTED acme \(1 scenarios')"
    echo "no-failed: $(lacks '^(FAILED|INVALID|REPLAY_MISMATCH)')" ;;
  test-bad-view)
    BROKEN_DEF='const broken = defineView({
  name: "broken",
  summary: "SQL that cannot run",
  sql: "SELECT missing_column AS id, 1 AS title FROM no_such_table",
  row: passthrough as never,
  columns: { id: "id", title: "title" },
  show: ["id", "title"],
});'
    boot
    run test
    echo "control-test: $([ "$EC" -eq 0 ] && echo ok || echo "failed(exit=$EC)")"
    BAD_VIEW="$BROKEN_DEF"; EXTRA_NAMES=', broken'
    boot
    run test
    echo "exit-nonzero: $([ "$EC" -ne 0 ] && echo yes || echo no)"
    echo "names-view: $(has 'broken')"
    : ;;
esac
