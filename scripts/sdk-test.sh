#!/bin/sh
# Give the types that `stacship sdk` writes for hard tables to the real compilers, and test the SDKs without a server.
# Takes about 10 seconds. `scripts/sdk-server-test.sh` uses them against a real one. Needs: bun install in app/, and Dart. `--write` first writes them again, which needs cargo and scripts/dev-db.sh start.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAILED: $1" >&2; exit 1; }
if [ "${1:-}" = --write ]; then
  export WRITE_SDK_FILES=1
  cargo test -q -p app --test table_details the_example_of_the_sdks
  cargo test -q -p stacship-cli the_written_files
fi

PATH="$PATH:$PWD/app/node_modules/.bin:$HOME/fvm/default/bin"
scripts/sdk-build.sh --check || fail "the SDK's files are old"
# Next to Dart, because they don't share anything.
typescript() {
  bun --bun app/node_modules/typescript/bin/tsc -p sdk/typescript/test || fail "the types for TypeScript"
  echo "TypeScript accepts what is right and refuses what is wrong"
  (cd sdk/typescript && bun test test/cases.test.ts) || fail "the SDK for TypeScript"
}
typescript >"$work/typescript" 2>&1 & typescript=$!

# In a copy with the project's tables next to the SDK, as an app has them.
mkdir -p "$work/sdk/dart"
cp -R sdk/example sdk/cases.json "$work/sdk/"
cp -R sdk/dart/lib sdk/dart/test sdk/dart/pubspec.yaml sdk/dart/analysis_options.yaml "$work/sdk/dart/"
cd "$work/sdk/dart"
{ dart pub get --offline || dart pub get; } >/dev/null 2>&1 || fail "the packages for Dart"
cp test/written/tables.dart lib/tables.dart
start() { # a file of lines that use the SDK
  printf "import 'package:stacship_sdk/stacship.dart';\nimport 'package:stacship_sdk/tables.dart';\nfinal app = StacShip(url: '', key: '');\nlate MenusRow menu;\n"
  cat "$1"
}
start test/right.txt >test/right.dart
dart analyze --fatal-infos . || fail "the types for Dart"
dart run test/tables_test.dart || fail "the rows in Dart"
start test/wrong.txt >test/wrong.dart
lines=$(dart analyze --format machine test/wrong.dart | grep '^ERROR' | cut -d'|' -f5 | sort -un | wc -l)
[ "$lines" -eq "$(wc -l <test/wrong.txt)" ] || { dart analyze test/wrong.dart; fail "Dart accepts something wrong"; }
echo "Dart accepts what is right and refuses what is wrong"
dart test test/cases_test.dart || fail "the SDK for Dart"
wait "$typescript" || { cat "$work/typescript"; exit 1; }
cat "$work/typescript"
