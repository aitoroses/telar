#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  --version)
    echo "darwin-cc: telar stand-in for the aarch64-apple-darwin C compiler"
    exit 0
    ;;
  -E)
    if [ "$#" -eq 2 ] && [[ "$2" == */detect_compiler_family.c ]]; then
      echo '"clang"'
      exit 0
    fi
    ;;
esac
compile=0
out=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -c) compile=1 ;;
    -o)
      shift
      out="${1:-}"
      ;;
  esac
  shift
done
if [ "$compile" -eq 1 ] && [ -n "$out" ]; then
  : >"$out"
  exit 0
fi
echo "darwin-cc: refused an invocation that is neither compiler detection nor -c ... -o <object>" >&2
exit 1
