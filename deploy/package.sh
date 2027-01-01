#!/usr/bin/env bash
# Put together what a server needs of this version: the program, the pages and this folder. ship.sh and the releases on GitHub
# use it.
# Usage: deploy/package.sh <folder with the program> <new folder>
set -euo pipefail
cd "$(dirname "$0")/.."
umask 022
fail() { echo "error: $1" >&2; exit 1; }
programs=${1:?which programs?} new=${2:?into which folder?}
[ -x "$programs/app" ] && [ -d app/public/build ] || fail "there is nothing to pack in $programs and app/public/build"
mkdir -p "$new/resources" "$new/public"
cp "$programs/app" "$new/app"
# Without the file `hot`, which says that Vite serves the pages.
cp -R app/public/build app/public/favicon.svg app/public/robots.txt "$new/public"
cp -R app/resources/views "$new/resources/views"
cp -R deploy "$new/deploy"
cp LICENSE "$new/LICENSE" 2>/dev/null || true
sed -n 's/^version = "\(.*\)"$/\1/p' app/Cargo.toml | head -1 >"$new/VERSION"
