#!/usr/bin/env bash
# Make the folders for the public repositories `stacship-js` and `stacship-dart` from sdk/, and test them there. Nothing is
# pushed. Takes about 15 seconds.
#
# Usage: scripts/publish-sdks.sh <folder>    a folder with a clone of both, or an empty one
#
# Look at `git diff` in both, then commit and push. The version is in sdk/publish/. Needs: bun install in app/, and Dart.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -n "${1:-}" ] || { sed -n '2,8p' "$0" | cut -c3-; exit 1; }
mkdir -p "$1"
to=$(cd "$1" && pwd)
root=$PWD
PATH="$PATH:$HOME/fvm/default/bin"
fail() { echo "FAILED: $1" >&2; exit 1; }
scripts/sdk-build.sh --check >/dev/null || fail "the SDK's files are old. Run scripts/sdk-build.sh"

# Everything but git's own folder is made new, so that nothing old stays.
for name in js dart; do
  folder=$to/stacship-$name
  mkdir -p "$folder"
  find "$folder" -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +
  cp -R "sdk/publish/$name/." "$folder"
  cp sdk/LICENSE "$folder"
  mkdir -p "$folder/test/written"
  cp sdk/cases.json "$folder/test/cases.json"
done

js=$to/stacship-js
cp -R sdk/typescript/src sdk/typescript/tsconfig.json sdk/build.ts "$js"
cp sdk/typescript/test/{cases.test.ts,support.ts,types.ts,bun.d.ts,tsconfig.json} "$js/test"
cp sdk/typescript/test/written/tables.ts "$js/test/written"
sed -i.old 's|"../../cases.json"|"./cases.json"|' "$js/test/support.ts"
sed -i.old 's|"rootDir": "../.."|"rootDir": ".."|' "$js/test/tsconfig.json"

dart=$to/stacship-dart
cp -R sdk/dart/lib sdk/dart/analysis_options.yaml "$dart"
cp sdk/dart/test/{cases_test.dart,support.dart,tables_test.dart} "$dart/test"
cp sdk/dart/test/written/*.dart "$dart/test/written"
cp sdk/example/menus.json "$dart/test"
sed -i.old -e 's|package:stacship_sdk/|package:stacship/|' -e "s|'../cases.json'|'test/cases.json'|" -e "s|'../example/menus.json'|'test/menus.json'|" "$dart"/test/*.dart "$dart"/test/written/*.dart

# In the app they say who wrote them. Here nobody runs that command.
sed -i.old "1s|.*|// Made from the description of StacShip's API. Don't edit this file.|" "$js/src/api.ts" "$dart/lib/api.dart"
find "$js" "$dart" \( -name '*.old' -o -name .DS_Store \) -delete

(
  cd "$js"
  ln -s "$root/app/node_modules" node_modules
  bun run build && bun run check
  rm node_modules
) >"$to/js.log" 2>&1 & testing=$!
(
  cd "$dart"
  { dart pub get --offline || dart pub get; } && dart analyze --fatal-infos && dart test
) >"$to/dart.log" 2>&1 || { cat "$to/dart.log"; fail "stacship-dart"; }
wait "$testing" || { cat "$to/js.log"; fail "stacship-js"; }
rm -rf "$dart/.dart_tool" "$dart/pubspec.lock" "$to/js.log" "$to/dart.log"
echo "Both are ready in $to, and their tests pass."
