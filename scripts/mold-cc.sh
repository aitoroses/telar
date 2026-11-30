#!/usr/bin/env bash
exec clang "$@" -fuse-ld=mold
