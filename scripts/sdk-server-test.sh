#!/bin/sh
# Use both SDKs against a real server, with users, files, an agent, jobs and live tables, and compile
# the code in the guides for coding agents. Takes about 30 seconds.
# Needs: bun, Dart, cargo build -p app -p stacship-cli --bins, scripts/dev-db.sh start and scripts/dev-storage.sh start.
# With `typescript` or `dart` only that one. With another command, that runs instead of the tests, such as
# `scripts/sdk-server-test.sh sleep 600`. $SDK_TEST names a file with the server's address and its keys.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
PATH="$PATH:$HOME/fvm/default/bin"
if [ $# -eq 0 ]; then
  # Each has a server and a database of its own...
  output=$(mktemp)
  trap 'rm -f "$output"' EXIT
  SDK_DB=stacship_sdk_test_dart PORT=8045 JOB_PORT=8046 GOOGLE_PORT=8048 "$0" dart >"$output" 2>&1 & dart=$!
  code=0
  "$0" typescript || code=1
  wait "$dart" || code=1
  cat "$output"
  exit $code
fi
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
name=${SDK_DB:-stacship_sdk_test}
port=${PORT:-8041}
job_port=${JOB_PORT:-8042}
google_port=${GOOGLE_PORT:-8043}
work=$(mktemp -d)
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY DATABASE_URL="$server/$name" APP_BASE_PATH="$root/app" LOG_LEVEL=error APP_URL="http://localhost:$port"
# Many cases start at the same moment, which can be more than a plan allows.
export LIMIT_REQUESTS=1000000 LIMIT_CONNECTIONS=4
export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL" STACSHIP_LOCAL_JOB_URLS=true
# The tests stand in for Google.
export STACSHIP_GOOGLE_URL="http://127.0.0.1:$google_port/google"
unset STACSHIP_KEY
scripts/dev-storage.sh status >/dev/null || { echo "Run scripts/dev-storage.sh start first." >&2; exit 1; }
# Files go into a folder of their own.
storage=$(scripts/dev-storage.sh env)
export $storage AWS_PREFIX="$name"
web= worker= agents= reference=
clean_up() {
  for process in $web $worker $agents; do kill "$process" 2>/dev/null || true; done
  if [ -n "$reference" ]; then
    psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $reference WITH (FORCE)" -c "DROP ROLE IF EXISTS ${reference}_login, ${reference}_sql, ${reference}_auth, ${reference}_owner, ${reference}_anon, ${reference}_authenticated, ${reference}_service" 2>/dev/null || true
  fi
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" 2>/dev/null || true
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
target/debug/app queue:work --queue=agents,runs --concurrency=12 --sleep=1 >/dev/null 2>&1 & agents=$!
tries=50
until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done

code=$("$root/target/debug/stacship" login | sed -n 's/.*code=//p' | head -1)
page "$APP_URL/register"
page "$APP_URL/register" -d '{"name":"Test","email":"sdk@example.test","password":"'"$(openssl rand -hex 12)"'"}'
# As the link in our email does. `cli-test.sh` opens the real one.
psql "$DATABASE_URL" -qc "UPDATE users SET email_verified_at = now()"
page "$APP_URL/cli" -d '{"code":"'"$code"'","approve":true}'
stacship login
mkdir "$work/shop"; cd "$work/shop"
stacship init
reference=$(sed -n 's/^project = "\(.*\)"/\1/p' stacship.toml)
cat >>stacship.toml <<TOML

[auth]
redirect_urls = ["http://localhost:3000/welcome"]
google = ["1234.apps.googleusercontent.com"]

[buckets.photos]
max_size = "60 MB"

[jobs.render]
timeout = "20s"

[jobs.push]
url = "http://127.0.0.1:$job_port/push"

[live]
tables = ["notes", "pairs", "messages", "storage.files"]
TOML
cp "$root/sdk/example/server.sql" migrations/1.sql
cp "$root/sdk/example/guide.sql" migrations/2.sql
cat >policies/all.sql <<'SQL'
CREATE POLICY own ON notes USING (owner = (SELECT auth.uid())) WITH CHECK (owner = (SELECT auth.uid()));
CREATE POLICY everyone ON pairs USING (true) WITH CHECK (true);
CREATE POLICY own ON storage.files USING (owner = (SELECT auth.uid())) WITH CHECK (owner = (SELECT auth.uid()));
SQL
cat >agents/helper.rs <<'RUST'
use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    #[serde(default)]
    seconds: u64,
    #[serde(default)]
    fails: bool,
}

#[derive(Serialize)]
struct Seen {
    notes: usize,
}

/// Counts the notes that it can see.
#[stacship::agent(signed_in)]
async fn helper(run: &Run, input: Input) -> Result<Seen> {
    if input.seconds > 0 {
        run.sleep(Duration::from_secs(input.seconds)).await?;
    }
    let table = if input.fails { "nothing" } else { "notes" };
    let notes: Vec<Value> = run.step("read", run.db().table(table).all()).await?;

    Ok(Seen { notes: notes.len() })
}
RUST
echo 'mod helper;' >>agents/lib.rs
stacship deploy
stacship keys create app --public --scopes data:read,data:write,agents:run,storage:read,storage:write --env-file keys.env
stacship keys create server --secret --scopes data:read,data:write,agents:run,storage:read,storage:write,auth:users,jobs:read,jobs:write,jobs:work --env-file keys.env
stacship jobs secret --env-file keys.env
echo 'GOOGLE_CLIENT_SECRET=not-a-real-client-secret' >google.env
stacship secrets set GOOGLE_CLIENT_SECRET --env-file google.env
export SDK_TEST="$work/test.json"
python3 - "$APP_URL" "$work/mail" "$job_port" "$google_port" >"$SDK_TEST" <<'PY'
import json, sys
keys = dict(line.strip().split('=', 1) for line in open('keys.env') if '=' in line)
print(json.dumps({'url': sys.argv[1], 'mail': sys.argv[2], 'jobPort': int(sys.argv[3]), 'googlePort': int(sys.argv[4]),
    'public': keys['STACSHIP_PUBLIC_KEY'], 'secret': keys['STACSHIP_SECRET_KEY'], 'jobSecret': keys['STACSHIP_JOB_SECRET']}))
PY
# The code in the guides, with the SDK that the command adds and the types of real tables.
case $1 in
  typescript)
    stacship sdk typescript web/stacship
    bun "$root/sdk/guide.ts" "$PWD"
    bun --bun "$root/app/node_modules/typescript/bin/tsc" -p web || fail "the examples in the guides" ;;
  dart)
    stacship sdk dart app/lib/stacship
    bun "$root/sdk/guide.ts" "$PWD" >/dev/null
    cp "$root/sdk/dart/pubspec.yaml" app/
    (cd app && { dart pub get --offline || dart pub get; } >/dev/null 2>&1 && dart analyze --no-fatal-warnings) || fail "the examples in the guides" ;;
esac
cd "$root"
case $1 in
  typescript) (cd sdk/typescript && bun test test/server.test.ts) ;;
  dart) (cd sdk/dart && { dart pub get --offline || dart pub get; } >/dev/null 2>&1 && dart test test/server_test.dart) ;;
  *) "$@" ;;
esac
