#!/usr/bin/env bash
set -euo pipefail

resolve_target() {
    local dir=""
    if [ -n "${CARGO_TARGET_DIR:-}" ]; then
        dir="$CARGO_TARGET_DIR"
    elif command -v cargo >/dev/null && command -v jq >/dev/null; then
        local meta
        if meta="$(cd "$root" && env -u CARGO_TARGET_DIR cargo metadata --format-version 1 --no-deps --locked 2>/dev/null)"; then
            dir="$(jq -r '.target_directory // empty' <<<"$meta" 2>/dev/null || true)"
        fi
    fi
    if [ -z "$dir" ]; then
        dir="$root/target"
    fi
    case "$dir" in
        /*) printf '%s\n' "$dir" ;;
        *) printf '%s\n' "$root/$dir" ;;
    esac
}

root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
skill="$root/.claude/skills/verify"
if [ -n "${TELAR_SEAT:-}" ] && [ "${1:-}" = build ]; then
    target="$(cd "$root" && scripts/check-cargo-output.sh 'verify.sh build')"
else
    target="$(resolve_target)"
fi
bin="$target/debug/telar"

usage() {
    echo "usage: verify.sh build | doctor | new <label> | run <run-dir> <name> [telar args...] | in <run-dir> <dir> <name> [telar args...] | installation <run-dir> <dir> [--fills <fills.js>] <scenario.json...> | configure <run-dir> <dir> <settings.js> | trail <run-dir> <installation> | tamper <run-dir> <installation> <name> [sql] | cleanup <run-dir>" >&2
    exit 64
}

scratch_of() {
    local run_dir="$1"
    [ -f "$run_dir/scratch" ] || { echo "not a verify run dir: $run_dir" >&2; exit 64; }
    cat "$run_dir/scratch"
}

cmd_build() {
    (
        cd "$root"
        if [ -z "${CARGO_TARGET_DIR:-}" ]; then
            unset CARGO_TARGET_DIR
        fi
        cargo build --quiet --locked -p telar-cli
    )
    touch "$bin"
    "$bin" --version
}

cmd_doctor() {
    local problems=0 pkgid want got stale
    for tool in cargo jq; do
        command -v "$tool" >/dev/null || { echo "MISSING tool $tool"; problems=1; }
    done
    [ "$problems" -eq 0 ] || exit 1
    pkgid="$(cd "$root" && env -u CARGO_TARGET_DIR cargo pkgid --offline -p telar-cli)"
    want="telar ${pkgid##*[#@]}"
    if [ ! -x "$bin" ]; then
        echo "MISSING binary $bin: run verify.sh build"
        exit 1
    fi
    got="$("$bin" --version)"
    [ "$got" = "$want" ] || { echo "VERSION got '$got' want '$want'"; problems=1; }
    stale="$(cd "$root" && find crates Cargo.toml Cargo.lock -type f -newer "$bin" -not -path '*/target/*' -not -path '*/tests/*' | head -n 1)"
    [ -z "$stale" ] || { echo "STALE $stale is newer than $bin: run verify.sh build"; problems=1; }
    [ "$problems" -eq 0 ] || exit 1
    echo "doctor: ok $got $bin head $(git -C "$root" rev-parse --short HEAD)"
}

cmd_new() {
    local label="${1:?label}" doctor run_dir scratch tmp="${TMPDIR:-/tmp}"
    doctor="$(cmd_doctor)" || { echo "$doctor"; exit 1; }
    run_dir="$target/verify/$(date -u +%Y%m%dT%H%M%SZ)-$label"
    scratch="$(mktemp -d "${tmp%/}/telar-verify.XXXXXX")"
    mkdir -p "$run_dir"
    printf '%s\n' "$scratch" >"$run_dir/scratch"
    git -C "$root" rev-parse HEAD >"$run_dir/head"
    echo "$doctor" | tee "$run_dir/doctor.txt"
    cp "$root"/docs/design/examples/t2-gated-check.scenario.json "$root"/docs/design/examples/t2-gated-check.spec.json "$scratch/"
    cp "$root"/docs/design/examples/t9a-ack*.json "$scratch/"
    cp "$skill"/fixtures/* "$scratch/"
    mkdir "$scratch/explore"
    cp "$root"/crates/telar-scenario/tests/fixtures/explore/*.json "$scratch/explore/"
    echo "run dir: $run_dir"
    echo "scratch: $scratch"
}

cmd_run() {
    local run_dir="${1:?run-dir}" name="${2:?name}"
    shift 2
    cmd_in "$run_dir" . "$name" "$@"
}

cmd_in() {
    local run_dir="${1:?run-dir}" dir="${2:?dir}" name="${3:?name}" scratch code seat="${VERIFY_SEAT:-}"
    shift 3
    scratch="$(scratch_of "$run_dir")"
    { [ -z "$seat" ] || printf 'TELAR_SEAT=%q ' "$seat"; printf '%q ' telar "$@"; echo; } >"$run_dir/$name.cmd"
    set +e
    (
        cd "$scratch/$dir" || exit 1
        unset TELAR_SEAT
        [ -z "$seat" ] || export TELAR_SEAT="$seat"
        XDG_CONFIG_HOME="$scratch/xdg-config" XDG_DATA_HOME="$scratch/xdg-data" XDG_STATE_HOME="$scratch/xdg-state" \
            "$bin" "$@"
    ) >"$run_dir/$name.stdout" 2>"$run_dir/$name.stderr"
    code=$?
    set -e
    echo "$code" >"$run_dir/$name.exit"
    cat "$run_dir/$name.cmd" "$run_dir/$name.stdout" "$run_dir/$name.stderr"
    echo "exit=$code"
}

cmd_installation() {
    local run_dir="${1:?run-dir}" dir="${2:?dir}" scratch tests f spec fills="" name=fixture
    shift 2
    if [ "${1:-}" = --fills ]; then
        fills="${2:?fills module}"
        shift 2
    fi
    [ $# -gt 0 ] || usage
    scratch="$(scratch_of "$run_dir")"
    if [ -n "$fills" ]; then
        name="$(sed -n 's/^const NAME = "\([a-z][a-z0-9-]*\)";$/\1/p' "$scratch/$fills")"
        [ -n "$name" ] || { echo "$fills has no line: const NAME = \"<name>\";" >&2; exit 1; }
    fi
    mkdir -p "$scratch/$dir"
    tests="$(cd "$scratch" && for f in "$@"; do
        spec="$(jq -r 'if (.spec | type) == "string" then .spec else empty end' "$f")"
        if [ -n "$spec" ]; then
            jq -c --slurpfile spec "$(dirname "$f")/$spec" '{scenario: (.spec = $spec[0])}' "$f"
        else
            jq -c '{scenario: .}' "$f"
        fi
    done | jq -cs .)"
    {
        echo "const tests = $tests;"
        echo 'const spec = tests[0].scenario.spec;'
        if [ -n "$fills" ]; then
            cat "$scratch/$fills"
        else
            echo 'const NAME = "fixture";'
            echo 'const FILLS = [];'
            echo 'function fill(frame) { return undefined; }'
        fi
        cat <<MJS
export const $name = { config: (settings) => settings };
const RUNNER = ["runner:wake", "runner:poll", "runner:end"];
export const declare = { type: "declare", v: 1, name: NAME, capabilities: [], opens: [], fills: [...FILLS, ...RUNNER], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "runner:wake") return answer({ ref: "ref-" + frame.args.seat.seat, state: "idle" });
  if (frame.point === "runner:poll") return answer({ ref: frame.args.ref, state: "idle" });
  if (frame.point === "runner:end") return answer(null);
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  if (FILLS.includes(frame.point)) {
    const value = fill(frame);
    if (value && value.error) return { type: "error", id: frame.id, code: value.error.code, message: value.error.message };
    return answer(value);
  }
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
MJS
    } >"$scratch/$dir/installation.mjs"
    cp "$scratch/$dir/installation.mjs" "$run_dir/$(echo "$dir" | tr / _).installation.mjs"
    echo "wrote $dir/installation.mjs: installation $name, $# scenarios"
}

cmd_configure() {
    local run_dir="${1:?run-dir}" dir="${2:?dir}" settings="${3:?settings.js}" scratch config
    scratch="$(scratch_of "$run_dir")"
    config="$scratch/$dir/telar.config.ts"
    [ -f "$config" ] || { echo "no $dir/telar.config.ts: run telar init first" >&2; exit 1; }
    grep -q '^export default ' "$config" || { echo "$config has no export default" >&2; exit 1; }
    sed "s|@SCRATCH@|$scratch|g" "$scratch/$settings" >"$scratch/$dir/settings.part"
    awk -v part="$scratch/$dir/settings.part" '
        /^export default / && !done { print "const verifySettings = {"; while ((getline l < part) > 0) print "  " l; print "};"; sub(/^export default /, "export default { ...verifySettings, ...("); open = 1; done = 1 }
        { line = $0 }
        open && /;[[:space:]]*$/ { sub(/;[[:space:]]*$/, ") };", line); open = 0 }
        { print line }
    ' "$config" >"$config.next"
    mv "$config.next" "$config"
    rm "$scratch/$dir/settings.part"
    cp "$config" "$run_dir/$(echo "$dir" | tr / _).telar.config.ts"
    echo "configured $dir/telar.config.ts with $settings"
}

home_trail() {
    local scratch="$1" installation="$2"
    printf '%s/xdg-data/telar/%s/trail.sqlite' "$scratch" "$installation"
}

cmd_trail() {
    local run_dir="${1:?run-dir}" installation="${2:?installation}" scratch trail
    command -v sqlite3 >/dev/null || { echo "MISSING tool sqlite3" >&2; exit 1; }
    scratch="$(scratch_of "$run_dir")"
    trail="$(home_trail "$scratch" "$installation")"
    [ -f "$trail" ] || { echo "no trail at $trail" >&2; exit 1; }
    sqlite3 "$trail" ".backup '$run_dir/$installation.trail.sqlite'"
    sqlite3 -header -separator "$(printf '\t')" "$trail" \
        'select seq, kind, case_id, source, method, payload from facts order by seq' | tee "$run_dir/$installation.facts.tsv"
}

cmd_tamper() {
    local run_dir="${1:?run-dir}" installation="${2:?installation}" name="${3:?name}" sql="${4:-}" scratch trail clean
    command -v sqlite3 >/dev/null || { echo "MISSING tool sqlite3" >&2; exit 1; }
    scratch="$(scratch_of "$run_dir")"
    trail="$(home_trail "$scratch" "$installation")"
    clean="$scratch/$installation.clean.sqlite"
    [ -f "$clean" ] || { [ -f "$trail" ] || { echo "no trail at $trail" >&2; exit 1; }; sqlite3 "$trail" ".backup '$clean'"; }
    rm -f "$trail" "$trail-wal" "$trail-shm"
    sqlite3 "$clean" ".backup '$trail'"
    if [ -z "$sql" ]; then
        echo "restored the clean $installation trail"
        return
    fi
    sqlite3 "$trail" "drop trigger facts_no_update; drop trigger facts_no_delete; $sql"
    printf '%s\n' "$sql" >"$run_dir/$name.sql"
    sqlite3 -header -separator "$(printf '\t')" "$trail" \
        'select seq, kind, id, case_id, method from facts order by seq' >"$run_dir/$name.facts.tsv"
    echo "tampered the $installation trail ($name): $sql"
}

cmd_cleanup() {
    local run_dir="${1:?run-dir}" scratch strays
    scratch="$(scratch_of "$run_dir")"
    case "$scratch" in
        */telar-verify.*) ;;
        *) echo "refusing to remove $scratch" >&2; exit 1 ;;
    esac
    strays="$(pgrep -f "$scratch" || true)"
    [ -z "$strays" ] || kill $strays
    rm -rf "$scratch"
    [ ! -e "$scratch" ] || { echo "scratch still present: $scratch" >&2; exit 1; }
    echo "removed $scratch; evidence kept in $run_dir:"
    ls "$run_dir"
}

case "${1:-}" in
    build) cmd_build ;;
    doctor) cmd_doctor ;;
    new) shift; cmd_new "$@" ;;
    run) shift; cmd_run "$@" ;;
    in) shift; cmd_in "$@" ;;
    installation) shift; cmd_installation "$@" ;;
    configure) shift; cmd_configure "$@" ;;
    trail) shift; cmd_trail "$@" ;;
    tamper) shift; cmd_tamper "$@" ;;
    cleanup) shift; cmd_cleanup "$@" ;;
    *) usage ;;
esac
