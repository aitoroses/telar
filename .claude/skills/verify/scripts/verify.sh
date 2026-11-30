#!/usr/bin/env bash
set -euo pipefail

root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
skill="$root/.claude/skills/verify"
target="${CARGO_TARGET_DIR:-$root/target}"
bin="$target/debug/telar"

usage() {
    echo "usage: verify.sh build | doctor | new <label> | run <run-dir> <name> [telar args...] | in <run-dir> <dir> <name> [telar args...] | installation <run-dir> <dir> <scenario.json...> | trail <run-dir> <trail.sqlite> | tamper <run-dir> <trail.sqlite> <copy.sqlite> <sql> | cleanup <run-dir>" >&2
    exit 64
}

scratch_of() {
    local run_dir="$1"
    [ -f "$run_dir/scratch" ] || { echo "not a verify run dir: $run_dir" >&2; exit 64; }
    cat "$run_dir/scratch"
}

cmd_build() {
    cargo build --quiet --locked -p telar-cli --manifest-path "$root/Cargo.toml"
    "$bin" --version
}

cmd_doctor() {
    local problems=0 pkgid want got stale
    for tool in cargo jq sqlite3; do
        command -v "$tool" >/dev/null || { echo "MISSING tool $tool"; problems=1; }
    done
    [ "$problems" -eq 0 ] || exit 1
    pkgid="$(cargo pkgid --offline --manifest-path "$root/Cargo.toml" -p telar-cli)"
    want="telar ${pkgid##*[#@]}"
    if [ ! -x "$bin" ]; then
        echo "MISSING binary $bin: run verify.sh build"
        exit 1
    fi
    got="$("$bin" --version)"
    [ "$got" = "$want" ] || { echo "VERSION got '$got' want '$want'"; problems=1; }
    stale="$(cd "$root" && find crates Cargo.toml Cargo.lock -type f -newer "$bin" -not -path '*/target/*' | head -n 1)"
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
    local run_dir="${1:?run-dir}" dir="${2:?dir}" name="${3:?name}" scratch code
    shift 3
    scratch="$(scratch_of "$run_dir")"
    printf '%q ' telar "$@" >"$run_dir/$name.cmd"
    echo >>"$run_dir/$name.cmd"
    set +e
    (cd "$scratch/$dir" && "$bin" "$@") >"$run_dir/$name.stdout" 2>"$run_dir/$name.stderr"
    code=$?
    set -e
    echo "$code" >"$run_dir/$name.exit"
    cat "$run_dir/$name.cmd" "$run_dir/$name.stdout" "$run_dir/$name.stderr"
    echo "exit=$code"
}

cmd_installation() {
    local run_dir="${1:?run-dir}" dir="${2:?dir}" scratch tests f spec
    shift 2
    [ $# -gt 0 ] || usage
    scratch="$(scratch_of "$run_dir")"
    mkdir -p "$scratch/$dir"
    tests="$(cd "$scratch" && for f in "$@"; do
        spec="$(jq -r 'if (.spec | type) == "string" then .spec else empty end' "$f")"
        if [ -n "$spec" ]; then
            jq -c --slurpfile spec "$(dirname "$f")/$spec" '{scenario: (.spec = $spec[0])}' "$f"
        else
            jq -c '{scenario: .}' "$f"
        fi
    done | jq -cs .)"
    cat >"$scratch/$dir/installation.mjs" <<MJS
const tests = $tests;
const spec = tests[0].scenario.spec;
export const fixture = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
MJS
    cp "$scratch/$dir/installation.mjs" "$run_dir/$(echo "$dir" | tr / _).installation.mjs"
    echo "wrote $dir/installation.mjs: $# scenarios"
}

cmd_trail() {
    local run_dir="${1:?run-dir}" trail="${2:?trail}" scratch base
    scratch="$(scratch_of "$run_dir")"
    base="$(basename "$trail")"
    [ -f "$scratch/$trail" ] || { echo "no trail at $scratch/$trail" >&2; exit 1; }
    sqlite3 "$scratch/$trail" ".backup '$run_dir/$base'"
    sqlite3 -header -separator "$(printf '\t')" "$scratch/$trail" \
        'select seq, kind, case_id, source, method, payload from facts order by seq' | tee "$run_dir/$base.facts.tsv"
}

cmd_tamper() {
    local run_dir="${1:?run-dir}" trail="${2:?trail}" copy="${3:?copy}" sql="${4:?sql}" scratch
    scratch="$(scratch_of "$run_dir")"
    [ -f "$scratch/$trail" ] || { echo "no trail at $scratch/$trail" >&2; exit 1; }
    sqlite3 "$scratch/$trail" ".backup '$scratch/$copy'"
    sqlite3 "$scratch/$copy" "drop trigger facts_no_update; drop trigger facts_no_delete; $sql"
    printf '%s\n' "$sql" >"$run_dir/$copy.sql"
    sqlite3 -header -separator "$(printf '\t')" "$scratch/$copy" \
        'select seq, kind, id, case_id, method from facts order by seq' >"$run_dir/$copy.facts.tsv"
    echo "tampered $copy: $sql"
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
    trail) shift; cmd_trail "$@" ;;
    tamper) shift; cmd_tamper "$@" ;;
    cleanup) shift; cmd_cleanup "$@" ;;
    *) usage ;;
esac
