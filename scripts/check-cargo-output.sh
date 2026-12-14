#!/usr/bin/env bash
set -euo pipefail

instance="${TELAR_SEAT:?run this check in the assigned seat}"
instance="${instance%%/*}"
state="${XDG_STATE_HOME:-$HOME/.local/state}"
cache="$state/telar/$instance/roots/cache"
target=""
build=""
fail() {
  printf 'Cannot run %s. Provision writable target and build directories under %s. Effective target: %s, build: %s.\n' \
    "$command_name" "$cache" "${target:-unknown}" "${build:-unknown}" >&2
  exit 1
}

command_name="${1:?name the build step}"
shift
[[ "$TELAR_SEAT" =~ ^[a-z][a-z0-9-]*/[^/]+$ && "$state" == /* ]] || fail
config=()
while (( $# )); do
  case "$1" in
    --config) [[ -n "${2:-}" ]] || fail; config+=(--config "$2"); shift ;;
    --config=*) config+=("$1") ;;
    --target-dir) [[ -n "${2:-}" && -z "$target" ]] || fail; target="$2"; shift ;;
    --target-dir=?*) [[ -z "$target" ]] || fail; target="${1#*=}" ;;
    *) fail ;;
  esac
  shift
done
if [[ -n "$target" ]]; then
  export CARGO_TARGET_DIR="$target"
fi
metadata="$(cargo metadata --offline --no-deps --format-version 1 ${config[@]+"${config[@]}"})" || fail
resolved="$(jq -er '.target_directory | strings' <<<"$metadata")" || fail
build="$(jq -er '.build_directory | strings' <<<"$metadata")" || fail
physical() {
  [[ -n "$1" && -d "$1" && -w "$1" ]] && (cd -P -- "$1" && pwd -P)
}
if [[ -n "$target" ]]; then
  explicit="$(physical "$target")" || fail
  [[ "$explicit" == "$(physical "$resolved")" ]] || fail
fi
target="$resolved"
allow_root=0
if [[ "${GITHUB_ACTIONS:-}" == true && "$TELAR_SEAT" == ci/s-000000 ]]; then
  cache="${GITHUB_WORKSPACE:?}/target"
  allow_root=1
fi
[[ ! -L "$cache" ]] || fail
root="$(physical "$cache")" || fail
for dir in "$target" "$build"; do
  path="$(physical "$dir")" || fail
  [[ "$path" == "$root/"* || ( "$allow_root" == 1 && "$path" == "$root" ) ]] || fail
done
printf '%s\n' "$target"
