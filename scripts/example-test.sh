#!/bin/sh
# Set up the example "Shared lists" as its README says, on a server of its own, and use it as three people.
# Checks that the SDKs in both apps are up to date, and builds the website and checks the Flutter app.
# Takes about 30 seconds.
# Needs: bun, Flutter, cargo build -p app -p stacship-cli --bins, scripts/dev-db.sh start and scripts/dev-storage.sh start.
# With `--write` it puts new SDKs into both apps. With a command, that runs instead of the tests, such as
# `scripts/example-test.sh sleep 3600` to try the apps by hand. Then their settings are in examples/shared-lists/.env.
# A stand-in answers for the model, unless you give the address of a real one in $STACSHIP_ANTHROPIC_URL and its key.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
example=$root/examples/shared-lists
PATH="$PATH:$HOME/fvm/default/bin"
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
name=${EXAMPLE_DB:-stacship_example_test}
port=${PORT:-8051}
model_port=${MODEL_PORT:-8052}
work=$(mktemp -d)
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY DATABASE_URL="$server/$name" APP_BASE_PATH="$root/app" LOG_LEVEL=error APP_URL="http://localhost:$port"
export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL"
export STACSHIP_ANTHROPIC_URL="http://127.0.0.1:$model_port"
unset STACSHIP_KEY
scripts/dev-storage.sh status >/dev/null || { echo "Run scripts/dev-storage.sh start first." >&2; exit 1; }
# Files go into a folder of their own.
storage=$(scripts/dev-storage.sh env)
export $storage AWS_PREFIX="$name"
web= worker= agents= model= reference= settings=
clean_up() {
  for process in $web $worker $agents $model; do kill "$process" 2>/dev/null || true; done
  if [ -n "$reference" ]; then
    psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $reference WITH (FORCE)" -c "DROP ROLE IF EXISTS ${reference}_login, ${reference}_sql, ${reference}_auth, ${reference}_owner, ${reference}_anon, ${reference}_authenticated, ${reference}_service" 2>/dev/null || true
  fi
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" 2>/dev/null || true
  [ -z "$settings" ] || rm -f "$settings"
  rm -rf "$work"
}
trap clean_up EXIT
trap 'exit 1' INT TERM
fail() { echo "FAILED: $1" >&2; [ ! -f "$work/out" ] || cat "$work/out" >&2; exit 1; }
stacship() { "$root/target/debug/stacship" "$@" >"$work/out" 2>&1 || fail "stacship $*"; }
page() { # what a browser does: cookies, and the token against forged requests
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}

psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "CREATE DATABASE $name" 2>/dev/null
target/debug/app migrate --force >/dev/null 2>&1 || fail "the migrations"
target/debug/app serve --port "$port" >"$work/web" 2>&1 & web=$!
# Emails end up in this worker's log.
MAIL_MAILER=log LOG_LEVEL=info target/debug/app queue:work --queue=default --sleep=1 >"$work/mail" 2>&1 & worker=$!
target/debug/app queue:work --queue=agents,runs --concurrency=12 --sleep=1 >"$work/agents" 2>&1 & agents=$!
bun "$example/test/model.ts" "$model_port" & model=$!
tries=50
until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done

code=$("$root/target/debug/stacship" login | sed -n 's/.*code=//p' | head -1)
page "$APP_URL/register"
page "$APP_URL/register" -d '{"name":"Test","email":"example@example.test","password":"'"$(openssl rand -hex 12)"'"}'
# As the link in our email does. `cli-test.sh` opens the real one.
psql "$DATABASE_URL" -qc "UPDATE users SET email_verified_at = now()"
page "$APP_URL/cli" -d '{"code":"'"$code"'","approve":true}'
stacship login
# What the README says, in a copy, because `init` writes the project into stacship.toml. The agents keep their build.
mkdir -p "$work/lists/web/src" "$work/lists/mobile/lib"
cd "$example"
cp -R stacship.toml .gitignore migrations policies agents "$work/lists"
[ ! -d web/src/stacship ] || cp -R web/src/stacship "$work/lists/web/src"
[ ! -d mobile/lib/stacship ] || cp -R mobile/lib/stacship "$work/lists/mobile/lib"
cp mobile/pubspec.yaml "$work/lists/mobile" 2>/dev/null || true
cd "$work/lists"
stacship init
reference=$(sed -n 's/^project = "\(.*\)"/\1/p' stacship.toml)
mkdir -p "$example/agents/target" && export CARGO_TARGET_DIR="$example/agents/target"
stacship deploy
unset CARGO_TARGET_DIR
stacship keys create Apps --public --scopes data:read,data:write,storage:read,storage:write,agents:run --env-file .env
for person in ann ben cy; do stacship users create $person@example.test --env-file users.env; done
echo 'ANTHROPIC_API_KEY=not-a-real-model-key' >model.env
stacship secrets set ANTHROPIC_API_KEY --env-file model.env

if [ "${1:-}" = --write ]; then
  stacship sdk typescript web/src/stacship
  stacship sdk dart mobile/lib/stacship
  mkdir -p "$example/web/src/stacship" "$example/mobile/lib/stacship"
  cp -R web/src/stacship/. "$example/web/src/stacship"
  cp -R mobile/lib/stacship/. "$example/mobile/lib/stacship"
  cp agents/Cargo.lock "$example/agents"
  echo "Both SDKs and agents/Cargo.lock are written."
  exit
elif [ $# -gt 0 ]; then
  settings="$example/.env"
  [ ! -e "$settings" ] || { settings=; fail "examples/shared-lists/.env is there already"; }
  cat .env users.env >"$settings"
  cd "$root"
  "$@"
  exit
fi

stacship sdk
! grep -q "written" "$work/out" || fail "the SDKs in the example are old. Run scripts/example-test.sh --write"
cat .env users.env >"$work/test.env"
export EXAMPLE_ENV="$work/test.env"
cd "$example/web"
code=0
(bun install --frozen-lockfile && bun run build --outDir "$work/site" --emptyOutDir) >"$work/site-out" 2>&1 & site=$!
(cd ../mobile && { flutter pub get --offline || flutter pub get; } && flutter analyze && flutter test) >"$work/mobile-out" 2>&1 & mobile=$!
bun test ../test/ || code=1
wait $site || { cat "$work/site-out"; echo "FAILED: the website"; code=1; }
wait $mobile || { tr '\r' '\n' <"$work/mobile-out" | tail -40; echo "FAILED: the Flutter app"; code=1; }
[ $code = 0 ] || exit $code
echo "PASSED: set up the example, shared lists as three people, and built the website and checked the app"
