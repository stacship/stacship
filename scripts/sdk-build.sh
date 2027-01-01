#!/bin/sh
# Write the SDKs' types from app/openapi.json, and the files that apps get. `--check` only says if they're old.
# Needs: bun install in app/.
set -eu
cd "$(dirname "$0")/.."
bun sdk/types.ts "$@"
bun sdk/build.ts "$@"
