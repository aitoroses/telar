#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
script="$PWD/scripts/cargo-target-dir.sh"

tmp="$(mktemp -d)"
cleanup() {
  git worktree remove --force --force "$tmp/wt-a" >/dev/null 2>&1 || true
  git worktree remove --force --force "$tmp/wt-b" >/dev/null 2>&1 || true
  git worktree prune >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT

git worktree add -q --detach "$tmp/wt-a" HEAD
git worktree add -q --detach "$tmp/wt-b" HEAD

cache="$tmp/cache"
mkdir -p "$cache" "$tmp/cargo-home"

t_a="$(cd "$tmp/wt-a" && env -u CARGO_TARGET_DIR XDG_CACHE_HOME="$cache" CARGO_HOME="$tmp/cargo-home" "$script")"
t_b="$(cd "$tmp/wt-b" && env -u CARGO_TARGET_DIR XDG_CACHE_HOME="$cache" CARGO_HOME="$tmp/cargo-home" "$script")"

if [ -z "$t_a" ] || [ "$t_a" != "$t_b" ]; then
  echo "cargo-target-dir: expected identical target dir across worktrees, got '$t_a' vs '$t_b'" >&2
  exit 1
fi
case "$t_a" in
  "$cache/telar-cargo-target/"*) ;;
  *)
    echo "cargo-target-dir: expected target under $cache/telar-cargo-target/, got '$t_a'" >&2
    exit 1
    ;;
esac

explicit="$(cd "$tmp/wt-a" && CARGO_TARGET_DIR="$tmp/explicit" XDG_CACHE_HOME="$cache" CARGO_HOME="$tmp/cargo-home" "$script")"
if [ "$explicit" != "$tmp/explicit" ]; then
  echo "cargo-target-dir: expected explicit CARGO_TARGET_DIR to win, got '$explicit'" >&2
  exit 1
fi

mkdir -p "$tmp/.cargo"
printf '[build]\ntarget-dir = "%s/from-config"\n' "$tmp" >"$tmp/.cargo/config.toml"
from_cfg="$(cd "$tmp/wt-a" && env -u CARGO_TARGET_DIR XDG_CACHE_HOME="$cache" CARGO_HOME="$tmp/cargo-home" "$script")"
if [ "$from_cfg" != "$tmp/from-config" ]; then
  echo "cargo-target-dir: expected ancestor .cargo/config.toml target-dir, got '$from_cfg'" >&2
  exit 1
fi

shared="$tmp/shared-target"
for side in alpha beta; do
  mkdir -p "$tmp/$side/crates/lib/src" "$tmp/$side/crates/app/src"
  printf '[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n' >"$tmp/$side/Cargo.toml"
  printf '[package]\nname = "mylib"\nversion = "0.1.0"\nedition = "2024"\n' >"$tmp/$side/crates/lib/Cargo.toml"
  printf '[package]\nname = "myapp"\nversion = "0.1.0"\nedition = "2024"\n[dependencies]\nmylib = { path = "../lib" }\n' >"$tmp/$side/crates/app/Cargo.toml"
done
printf 'pub fn only_alpha() -> u32 { 1 }\n' >"$tmp/alpha/crates/lib/src/lib.rs"
printf 'pub fn val() -> u32 { mylib::only_alpha() }\n#[test] fn t() { assert_eq!(val(), 1); }\n' >"$tmp/alpha/crates/app/src/lib.rs"
printf 'pub fn only_beta() -> u32 { 2 }\n' >"$tmp/beta/crates/lib/src/lib.rs"
printf 'pub fn val() -> u32 { mylib::only_beta() }\n#[test] fn t() { assert_eq!(val(), 2); }\n' >"$tmp/beta/crates/app/src/lib.rs"
touch -t 202601010000 "$tmp/beta/crates/lib/src/lib.rs" "$tmp/beta/crates/app/src/lib.rs"

(cd "$tmp/alpha" && CARGO_TARGET_DIR="$shared" "$script" --run cargo test --quiet >/dev/null)
(cd "$tmp/beta" && CARGO_TARGET_DIR="$shared" "$script" --run cargo test --quiet >/dev/null)
if [ -e "$tmp/alpha/target" ] || [ -e "$tmp/beta/target" ]; then
  echo "cargo-target-dir: created per-checkout target dir" >&2
  exit 1
fi

echo "cargo-target-dir: shared target resolution passed"
