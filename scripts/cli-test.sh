#!/bin/sh
# Use the real `stacship` command and its MCP server against a real server, from sign-in to a deploy that a person has
# to approve. Its agents are the examples of the guide for coding agents. Takes a bit over a minute.
# Needs: bun, cargo build -p app -p stacship-cli --bins, scripts/dev-db.sh start and scripts/dev-storage.sh start.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
. scripts/edition.sh
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
name=stacship_cli_test
port=${PORT:-8017}
model_port=${MODEL_PORT:-8016}
work=$(mktemp -d)
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY DATABASE_URL="$server/$name" APP_BASE_PATH="$root/app" LOG_LEVEL=warn APP_URL="http://localhost:$port"
# So that `usage` has limits to show, with and without plans.
export LIMIT_DATABASE_MB=500 LIMIT_REQUESTS=50
export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL"
unset STACSHIP_KEY
scripts/dev-storage.sh status >/dev/null || { echo "Run scripts/dev-storage.sh start first." >&2; exit 1; }
# Files go into a folder of their own.
storage=$(scripts/dev-storage.sh env)
export $storage AWS_PREFIX=cli-test
# The model is this script's own server, so the project's key is not a real one.
export STACSHIP_ANTHROPIC_URL="http://127.0.0.1:$model_port"
# The same server also stands in for Google. It signs with a key of its own.
export STACSHIP_GOOGLE_URL="http://127.0.0.1:$model_port/google"
# The same server is also the one that jobs go to. Deploys refuse such an address without this.
export STACSHIP_LOCAL_JOB_URLS=true
web= worker= agents= model= live= reference=
clean_up() {
  for process in $web $worker $agents $model $live; do kill "$process" 2>/dev/null || true; done
  if [ -n "$reference" ]; then
    psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $reference WITH (FORCE)" -c "DROP DATABASE IF EXISTS ${reference}_new WITH (FORCE)" -c "DROP DATABASE IF EXISTS ${reference}_old WITH (FORCE)" -c "DROP ROLE IF EXISTS ${reference}_login, ${reference}_sql, ${reference}_auth, ${reference}_owner, ${reference}_anon, ${reference}_authenticated, ${reference}_service" 2>/dev/null || true
  fi
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "DROP ROLE IF EXISTS ${name}_backup" 2>/dev/null || true
  rm -rf "$work"
}
trap clean_up EXIT
fail() { echo "FAILED: $1"; [ -z "${GITHUB_ACTIONS:-}" ] || echo "::error::$1"; [ ! -f "$work/out" ] || cat "$work/out"; exit 1; }
stacship() { "$root/target/debug/stacship" "$@"; }
expect() { # exit code, text in the output, then the command
  code=$1 text=$2; shift 2
  got=0; stacship "$@" >"$work/out" 2>&1 || got=$?
  [ "$got" = "$code" ] || fail "stacship $* exited with $got instead of $code"
  grep -qF -- "$text" "$work/out" || fail "stacship $* didn't say: $text"
}
tool() { # tool, arguments, text in the answer
  printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" | stacship mcp >"$work/out"
  grep -qF -- "$3" "$work/out" || fail "the tool $1 didn't say: $3"
}
page() { # what a browser does: cookies, and the token against forged requests
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -w '%{http_code}' -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}

api() { # expected status, method, path, body, key, and a user's token
  curl -s -o "$work/out" -w '%{http_code}' -X "$2" "$APP_URL/api/v1$3" -H 'Content-Type: application/json' -H "apikey: $5" ${6:+-H "Authorization: Bearer $6"} -d "$4" >"$work/status"
  [ "$(cat "$work/status")" = "$1" ] || fail "$2 $3 got $(cat "$work/status") instead of $1"
}
field() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$work/out" "$1"; }

cat >"$work/model.py" <<'MODEL'
import base64, json, os, signal, subprocess, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit
key, asked = sys.argv[2], {}
subprocess.run(['openssl', 'genrsa', '-out', key, '2048'], check=True, capture_output=True)
modulus = subprocess.run(['openssl', 'rsa', '-in', key, '-noout', '-modulus'], check=True, capture_output=True, text=True).stdout
text = lambda data: base64.urlsafe_b64encode(data).rstrip(b'=').decode()
def sign(claims):
    content = '.'.join(text(json.dumps(part).encode()) for part in ({'alg': 'RS256', 'kid': 'stand-in'}, claims))
    signature = subprocess.run(['openssl', 'dgst', '-sha256', '-sign', key], input=content.encode(), check=True, capture_output=True).stdout
    return f'{content}.{text(signature)}'
class Model(BaseHTTPRequestHandler):
    def answer(self, value):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(value).encode())
    def do_GET(self):
        address = urlsplit(self.path)
        if address.path == '/google/keys':
            return self.answer({'keys': [{'kty': 'RSA', 'alg': 'RS256', 'use': 'sig', 'kid': 'stand-in', 'e': 'AQAB', 'n': text(bytes.fromhex(modulus.strip().split('=')[1]))}]})
        asked.update({name: values[0] for name, values in parse_qs(address.query).items()})
        self.send_response(302)
        self.send_header('location', asked['redirect_uri'] + '?' + urlencode({'state': asked['state'], 'code': 'from-google'}))
        self.end_headers()
    def do_POST(self):
        body = self.rfile.read(int(self.headers['content-length'])).decode()
        if self.path == '/jobs':
            with open(sys.argv[3], 'a') as calls:
                calls.write(json.dumps({'id': self.headers['webhook-id'], 'at': self.headers['webhook-timestamp'], 'signature': self.headers['webhook-signature'], 'body': body}) + '\n')
            return self.answer({'shipped': True})
        if self.path == '/google/token':
            sent = {name: values[0] for name, values in parse_qs(body).items()}
            if (sent['code'], sent['client_secret'], sent['redirect_uri']) != ('from-google', 'not-a-real-client-secret', asked['redirect_uri']):
                return self.answer({'error': 'invalid_grant'})
            now = int(time.time())
            return self.answer({'id_token': sign({'iss': 'https://accounts.google.com', 'aud': sent['client_id'], 'sub': '1', 'email': 'dee@gmail.com', 'email_verified': True, 'nonce': asked['nonce'], 'iat': now, 'exp': now + 3600})})
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.end_headers()
        send = lambda event: self.wfile.write(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode())
        send({'type': 'message_start', 'message': {'id': 'm', 'model': 'stand-in', 'usage': {'input_tokens': 412, 'output_tokens': 1}}})
        send({'type': 'content_block_start', 'index': 0, 'content_block': {'type': 'text', 'text': ''}})
        for text in ['{"title": "Lunch for', ' two", "description": "Soup and cake."}']:
            send({'type': 'content_block_delta', 'index': 0, 'delta': {'type': 'text_delta', 'text': text}})
        send({'type': 'content_block_stop', 'index': 0})
        send({'type': 'message_delta', 'delta': {'stop_reason': 'end_turn'}, 'usage': {'output_tokens': 38}})
        send({'type': 'message_stop'})
    def log_message(self, *_): pass
signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
HTTPServer(('127.0.0.1', int(sys.argv[1])), Model).serve_forever()
MODEL
python3 "$work/model.py" "$model_port" "$work/google.pem" "$work/calls" & model=$!

psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "CREATE DATABASE $name" 2>/dev/null
target/debug/app migrate --force >/dev/null 2>&1 || fail "the migrations"
target/debug/app serve --port "$port" >"$work/web" 2>&1 & web=$!
# Emails end up in this worker's log.
MAIL_MAILER=log LOG_LEVEL=info target/debug/app queue:work --queue=default --sleep=1 >"$work/mail" 2>&1 & worker=$!
target/debug/app queue:work --queue=agents,runs --concurrency=12 --sleep=1 >/dev/null 2>&1 & agents=$!
tries=50
until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done

mkdir "$work/shop"; cd "$work/shop"
expect 1 not_signed_in init
expect 2 "/cli?code=" login
code=$(sed -n 's/.*code=//p' "$work/out" | head -1)
page "$APP_URL/register" >/dev/null
person='{"name":"Test","email":"cli@example.test","password":"'$(openssl rand -hex 12)'"}'
answer=$(page "$APP_URL/register" -d "$person")
[ "$answer" = 302 ] || fail "signing up got $answer"
decision='{"code":"'$code'","approve":true}'
answer=$(page "$APP_URL/cli" -d "$decision")
[ "$answer" = 302 ] || fail "approving got $answer"
expect 0 "Signed in" login
# Nobody makes a project before they opened the link in our email.
expect 1 "isn't confirmed yet" init
tries=50
until link=$(grep -oE "$APP_URL/verify-email/[^\\\"' <>]+" "$work/mail" | head -1 | sed 's/&amp;/\&/g') && [ -n "$link" ]; do
  tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the email with the link"; sleep 0.2
done
answer=$(page "$link")
[ "$answer" = 302 ] || fail "confirming the address got $answer"

printf '[live]\ntables = []\n' >stacship.toml
expect 0 "Created shop" init
grep -q "^\[live\]" stacship.toml || fail "init deleted settings"
sed -i.bak '/^\[live\]/,$d' stacship.toml && rm stacship.toml.bak
reference=$(sed -n 's/^project = "\(.*\)"/\1/p' stacship.toml)
expect 0 "Connected to shop" init
# Commands find the project from a folder inside it.
cd agents
expect 0 "deploy" keys
cd ..
expect 1 no_agents agents build
# The examples of the guide that `init` wrote. Each starts with its file's name.
python3 - <<'EXAMPLES'
import re
guide = ''.join(open(f'.claude/skills/stacship/{name}.md').read() for name in ['writing-agents', 'background-work'])
for name, code in re.findall(r'```rust\n// (agents/\w+\.rs)\n(.*?)```', guide, re.S):
    open(name, 'w').write(code)
EXAMPLES
expect 1 agent_left_out agents build
printf 'mod concierge;\nmod daily_report;\nmod diary;\nmod handle_payment;\nmod menu_editor;\nmod send_invitation;\n' >>agents/lib.rs
expect 0 menu_editor agents build
git init -q .
[ "$(git status --porcelain -uall agents | cut -c4- | tr '\n' ' ')" = "agents/.gitignore agents/Cargo.lock agents/Cargo.toml agents/concierge.rs agents/daily_report.rs agents/diary.rs agents/handle_payment.rs agents/lib.rs agents/menu_editor.rs agents/send_invitation.rs " ] || fail "git sees more of agents/ than it should"
echo 'CREATE TABLE menus (id int PRIMARY KEY, title text, description text);' >migrations/1.sql
expect 0 "only a plan" deploy --plan
expect 0 "no active agents" agents
expect 0 "Adds agent menu_editor" deploy
expect 0 "Up to date" deploy
# The SDKs: added, found again from any folder, and a deploy says when their types are old.
expect 1 no_sdk sdk
expect 0 "written    client.js" sdk typescript web/src/stacship
expect 0 "unchanged  3 files" sdk typescript web/src/stacship
mkdir app; echo 'name: app' >app/pubspec.yaml
expect 0 "Run \`dart pub add http crypto\` in the app" sdk dart app/lib/stacship
grep -q '^  menus: {' web/src/stacship/tables.ts && grep -q 'class MenusTable' app/lib/stacship/tables.dart || fail "the types of the tables"
echo 'ALTER TABLE menus ADD COLUMN note text;' >migrations/1_menu_note.sql
expect 0 "only a plan" deploy --plan
! grep -q "older than this" "$work/out" || fail "a plan changes no types"
expect 0 "The SDK in web/src/stacship is older than this. Run \`stacship sdk\`" deploy
expect 0 "The SDK in app/lib/stacship is older" deploy
(cd web/src && expect 0 "written    tables.dart" sdk)
tool sdk '{}' '\"unchanged\":11'
tool sdk '{"language":"typescript","folder":"site/stacship"}' '\"client.js\"'
tool sdk '{"language":"typescript","folder":"../site"}' file_outside
grep -q 'note: string' web/src/stacship/tables.ts || fail "the types weren't updated"
expect 0 "Up to date" deploy
! grep -q "older than this" "$work/out" || fail "the types are still old"
echo mine >web/src/stacship/tables.ts
expect 1 file_exists sdk typescript web/src/stacship
[ "$(cat web/src/stacship/tables.ts)" = mine ] || fail "a file of someone else was replaced"
rm -r web app site
expect 0 "1 (active)" agents
cat >agents/greeter.rs <<'AGENT'
use stacship::prelude::*;

/// Greets someone.
#[stacship::agent(public)]
async fn greeter(_run: &Run, name: String) -> Result<String> {
    Ok(format!("Hello {name}"))
}

/// Sleeps for an hour.
#[stacship::agent]
async fn napper(run: &Run, _input: Value) -> Result<()> {
    run.log("Good night.");
    run.sleep(Duration::from_secs(3600)).await
}

/// Keeps a note for the user who is signed in.
#[stacship::agent(signed_in)]
async fn keeper(run: &Run, text: String) -> Result<Value> {
    let user = run.user_id().await?.unwrap_or_default();
    let note = run.storage().bucket("photos").file(format!("notes/{user}.png"));
    let saved = run.step("save", note.clone().write("image/png", text).replace()).await?;
    let text = run.step("read", note.text()).await?;

    Ok(json!({ "owner": saved.owner, "text": text, "user": user }))
}
AGENT
echo 'mod greeter;' >>agents/lib.rs
expect 0 "can use your model budget" deploy
expect 0 "2 (active)" agents
expect 0 "signed-in users" agents
expect 0 "Version 1 is active" agents rollback
expect 1 not_found agents rollback
expect 0 "Version 2 is active" agents rollback 2

run_of() { python3 -c 'import re, sys; print(re.search(r"run ([0-9a-f-]{36})", open(sys.argv[1]).read())[1])' "$work/out"; }

# Running agents: one that ends, one that sleeps, and options that make no sense.
expect 0 "Hello Ada" agents run greeter --input '"Ada"' --watch
expect 0 "Hello Ada" runs "$(run_of)"
echo '"Bea"' >"$work/name.json"
expect 0 "Hello Bea" agents run greeter --input-file "$work/name.json" --as public --watch
expect 0 "Started greeter" agents run greeter --input '"Cy"'
expect 1 invalid_input agents run greeter --input Ada
expect 1 "Failed: " agents run greeter --input 5 --watch
expect 1 not_found agents run nobody
expect 1 usage agents --watch
expect 1 usage logs
expect 1 not_found logs 01890000-0000-7000-8000-000000000000 --watch
expect 3 "goes on by itself" agents run napper --watch --timeout 3
grep -q "sleeps until" "$work/out" || fail "it doesn't show the sleep"
nap=$(run_of)
expect 0 "log: Good night." logs "$nap" --kind log
expect 0 "$nap" runs --agent napper --status waiting
expect 0 Cancelled cancel "$nap"
expect 1 "Cancelled" logs "$nap" --watch
expect 0 "no such runs" runs --status running
expect 1 permission_denied keys create Approver --secret --scopes agents:run,agents:approve --env-file .env

expect 1 read_only sql "INSERT INTO menus VALUES (1, 'Lunch')"
expect 0 "1 rows changed" sql --write "INSERT INTO menus VALUES (1, 'Lunch')"
expect 1 permission_denied sql --write "DROP TABLE menus"
expect 0 "1 rows." sql "SELECT * FROM menus"
expect 0 "0 rows." sql --as public "SELECT * FROM menus"
# Policies as a signed-in user sees them.
user=$(psql "$server/$reference" -qAtc "INSERT INTO auth.users (email) VALUES ('ada@example.test') RETURNING id")
expect 0 "ada@example.test" sql "SELECT id, email FROM auth.users"
expect 0 "$user" sql --as "$user" "SELECT auth.uid()"
expect 0 "0 rows." sql --as "$user" "SELECT * FROM menus"
expect 1 permission_denied sql "SELECT password FROM auth.users"
expect 1 usage sql --as ada "SELECT 1"
expect 1 not_found sql --as 00000000-0000-4000-8000-000000000000 "SELECT 1"
expect 0 "written to .env" keys create Server --secret --env-file .env
grep -q '^STACSHIP_SECRET_KEY=stacship_secret_' .env || fail "the key isn't in .env"
expect 0 Server keys
expect 0 Revoked keys revoke "$(awk '$2 == "Server" { print $1 }' "$work/out")"

# The app's users: settings in stacship.toml, then an account with the code from the email, and only their own rows.
printf '\n[auth]\nname = "Corner Shop"\n' >>stacship.toml
expect 0 'Sets `name` of [auth] to "Corner Shop"' deploy --plan
echo 'CREATE TABLE notes (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text, owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE);' >migrations/1_notes.sql
echo 'CREATE POLICY own_notes ON notes USING (owner = auth.uid()) WITH CHECK (owner = auth.uid());' >policies/notes.sql
expect 0 'Sets `name` of [auth]' deploy
expect 0 "Up to date" deploy
expect 0 "Connected to shop" init
grep -q 'name = "Corner Shop"' stacship.toml || fail "init lost the settings"
expect 0 "written to app.env" keys create App --public --env-file app.env
expect 0 "written to app.env" keys create Users --secret --scopes auth:users --env-file app.env
public=$(sed -n 's/^STACSHIP_PUBLIC_KEY=//p' app.env) secret=$(sed -n 's/^STACSHIP_SECRET_KEY=//p' app.env)
password=$(openssl rand -hex 12)
api 202 POST /auth/sign-up '{"email":"bea@example.test"}' "$public"
tries=100
until code=$(sed -n 's/.*finish signing up:[^0-9]*\([0-9]\{6\}\).*/\1/p' "$work/mail"); [ -n "$code" ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat "$work/mail"; fail "no email came"; }; sleep 0.1; done
grep -q "Your code for Corner Shop" "$work/mail" || fail "the email doesn't name the app"
api 200 POST /auth/verify '{"email":"bea@example.test","code":"'$code'","password":"'$password'"}' "$public"
bea=$(field access_token) refresh=$(field refresh_token)
api 201 POST '/data/notes' '{"body":"Only for Bea"}' "$public" "$bea"
api 201 POST /auth/users '{"email":"cy@example.test","password":"'$password'"}' "$secret"
api 200 POST /auth/sign-in '{"email":"cy@example.test","password":"'$password'"}' "$public"
cy=$(field access_token)
api 200 GET /data/notes '' "$public" "$bea"; grep -q "Only for Bea" "$work/out" || fail "Bea can't read their own note"
api 200 GET /data/notes '' "$public" "$cy"; ! grep -q "Only for Bea" "$work/out" || fail "Cy reads Bea's note"
# Files: a bucket and a policy from files, then an upload straight to the storage, that only Bea can read.
python3 - <<'BUCKETS'
text = open('stacship.toml').read()
open('stacship.toml', 'w').write(text.replace('[auth]', '[buckets.photos]\nmax_size = "1 MB"\ntypes = ["image/*"]\n\n[auth]'))
BUCKETS
echo "CREATE POLICY own_photos ON storage.files USING (bucket = 'photos' AND owner = auth.uid()) WITH CHECK (bucket = 'photos' AND owner = auth.uid());" >policies/photos.sql
expect 0 "Adds bucket photos for files up to 1 MB of type image/*" deploy
expect 0 "Up to date" deploy
expect 0 "written to files.env" keys create Photos --public --scopes storage:read,storage:write --env-file files.env
photos=$(sed -n 's/^STACSHIP_PUBLIC_KEY=//p' files.env)
printf 'not really a picture' >beach.png
api 403 POST /storage/photos '{"path":"beach.png","size":20,"type":"image/png"}' "$public" "$bea"
api 400 POST /storage/photos '{"path":"beach.png","size":2000000,"type":"image/png"}' "$photos" "$bea"
api 201 POST /storage/photos '{"path":"trips/beach.png","size":20,"type":"image/png"}' "$photos" "$bea"
upload=$(field id) address=$(field url)
answer=$(curl -s -o /dev/null -w '%{http_code}' -X PUT -H 'Content-Type: image/png' --data-binary @beach.png "$address")
[ "$answer" = 200 ] || fail "the storage answered $answer"
api 404 POST "/uploads/$upload" '' "$photos" "$cy"
api 200 POST "/uploads/$upload" '' "$photos" "$bea"
api 404 GET /storage/photos/trips/beach.png '' "$photos" "$cy"
api 200 GET /storage/photos/trips/beach.png '' "$photos" "$bea"
address=$(field url)
[ "$(curl -s "$address")" = "not really a picture" ] || fail "the file has another content"
expect 0 "trips/beach.png" sql "SELECT path FROM storage.files"
expect 0 "0 rows." sql --as public "SELECT path FROM storage.files"
api 200 DELETE /storage/photos/trips/beach.png '' "$photos" "$bea"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$address")" = 404 ] || fail "a deleted file can still be read"
! grep -qF "X-Amz-Signature" "$work/web" || fail "an address for a file is in the log"
# An agent that only signed-in users can start, and that works with Bea's files.
expect 0 "written to runs.env" keys create Runs --public --scopes agents:run,storage:read --env-file runs.env
runs=$(sed -n 's/^STACSHIP_PUBLIC_KEY=//p' runs.env)
api 403 POST /agents/keeper/runs '{"input":"hello"}' "$runs"
api 403 POST /agents/napper/runs '{}' "$runs" "$bea"
api 201 POST /agents/keeper/runs '{"input":"from an agent"}' "$runs" "$bea"
run=$(field id)
tries=100
until api 200 GET "/runs/$run" '' "$runs" "$bea"; [ "$(field status)" = completed ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat "$work/out"; fail "the user's run didn't finish"; }; sleep 0.1; done
python3 -c 'import json, sys; out = json.load(open(sys.argv[1]))["output"]; assert out["owner"] == out["user"] != "" and out["text"] == "from an agent", out' "$work/out" || fail "the agent wasn't Bea"
# Jobs: one that StacShip sends to a server, which checks the signature, and one that an agent starts for a worker.
python3 - "$model_port" <<'JOBS'
import sys
text = open('stacship.toml').read()
jobs = f'[jobs.ship]\nurl = "http://127.0.0.1:{sys.argv[1]}/jobs"\n\n[jobs.pack]\ntimeout = "2m"\n\n'
jobs += '[schedules.sweep]\ncron = "* * * * *"\ntimezone = "Asia/Karachi"\nstarts = "ship"\ninput = { since = 2027-01-01 }\n\n'
jobs += '[webhooks.stripe]\nverify = "stripe"\nsecret = "STRIPE_WEBHOOK"\nstarts = "cashier"\n\n'
jobs += '[jobs.tell]\n\n[changes.new-menu]\ntable = "menus"\non = ["insert"]\nwhen = "NEW.title <> \'draft\'"\nstarts = "tell"\n\n'
jobs += '[live]\ntables = ["notes", "storage.files"]\n\n'
open('stacship.toml', 'w').write(text.replace('[buckets.photos]', jobs + '[buckets.photos]'))
JOBS
cat >agents/cashier.rs <<'AGENT'
use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Payment {
    id: String,
    event: String,
    body: Value,
}

/// Notes what was paid.
#[stacship::agent]
async fn cashier(_run: &Run, payment: Payment) -> Result<Value> {
    Ok(json!({ "id": payment.id, "event": payment.event, "amount": payment.body["data"]["object"]["amount"] }))
}
AGENT
cat >agents/packer.rs <<'AGENT'
use stacship::prelude::*;

/// Has an order packed.
#[stacship::agent]
async fn packer(run: &Run, order: i64) -> Result<()> {
    run.step("pack", run.start("pack", json!({ "order": order }))).await.map(drop)
}
AGENT
printf 'mod cashier;\nmod packer;\n' >>agents/lib.rs
expect 0 "stacship jobs secret" deploy --plan
expect 0 "Adds job pack, which waits for a worker of yours" deploy
grep -q "Adds webhook stripe, which starts cashier with what Stripe sends to $APP_URL/hooks/" "$work/out" || fail "the deploy doesn't show the webhook's address"
grep -q "Adds change new-menu, which starts tell when a row of menus is added, if NEW.title <> 'draft'" "$work/out" || fail "the deploy doesn't show the change"
expect 1 usage jobs secret
expect 0 "written to jobs.env as STACSHIP_JOB_SECRET" jobs secret --env-file jobs.env
! grep -q whsec_ "$work/out" || fail "the signing secret is shown"
expect 0 "also works until" jobs secret --env-file jobs.env
expect 0 "written to jobs.env" keys create Jobs --secret --scopes jobs:read,jobs:write,jobs:work --env-file jobs.env
jobs=$(sed -n 's/^STACSHIP_SECRET_KEY=//p' jobs.env)
finished() { # a job
  tries=100
  until api 200 GET "/jobs/$1" '' "$jobs"; [ "$(field status)" = succeeded ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the job didn't finish"; sleep 0.1; done
}
api 201 POST /jobs '{"name":"ship","input":{"order":42}}' "$jobs"
job=$(field id)
finished "$job"
[ "$(field result)" = "{'shipped': True}" ] || fail "the server's answer isn't the result"
python3 - "$work/calls" "$job" <<'CHECK' || fail "the signature is wrong"
import base64, hashlib, hmac, json, sys
# The schedule starts the same job every minute...
[call] = [call for call in map(json.loads, open(sys.argv[1])) if call['id'] == sys.argv[2]]
secret = next(line.split('=', 1)[1] for line in open('jobs.env').read().split('\n') if line.startswith('STACSHIP_JOB_SECRET='))
key = base64.b64decode(secret.removeprefix('whsec_'))
content = f"{call['id']}.{call['at']}.{call['body']}".encode()
right = 'v1,' + base64.b64encode(hmac.new(key, content, hashlib.sha256).digest()).decode()
sys.exit(right not in call['signature'].split() or len(call['signature'].split()) != 2)
CHECK
# The webhook starts an agent, once, and only for whoever has its secret.
stripe() { # expected status, secret
  python3 - "$hook" "$1" "$2" >"$work/out" <<'STRIPE' || { cat "$work/out"; fail "the webhook didn't answer $1"; }
import hashlib, hmac, sys, time, urllib.error, urllib.request
address, expected, secret = sys.argv[1:]
at, body = str(int(time.time())), '{"id": "evt_1", "type": "invoice.paid", "data": {"object": {"amount": 4200}}}'
signature = hmac.new(secret.encode(), f'{at}.{body}'.encode(), hashlib.sha256).hexdigest()
request = urllib.request.Request(address, body.encode(), {'Stripe-Signature': f't={at},v1={signature}', 'Content-Type': 'application/json'})
try:
    answer = urllib.request.urlopen(request)
except urllib.error.HTTPError as error:
    answer = error
print(answer.read().decode())
sys.exit(str(answer.status) != expected)
STRIPE
}
api 200 GET /webhooks '' "$jobs"; grep -q '"missing_secrets":\["STRIPE_WEBHOOK"\]' "$work/out" || fail "nobody says that the secret is missing"
hook=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["webhooks"][0]["url"])' "$work/out")
signs="whsec_$(openssl rand -hex 16)"
stripe 409 "$signs"
echo "STRIPE_WEBHOOK=$signs" >hooks.env
expect 1 invalid_request secrets set STRIPE_WEBHOOK --env-file hooks.env --webhook --host api.stripe.com
expect 0 "only checks what webhooks receive" secrets set STRIPE_WEBHOOK --env-file hooks.env --webhook
! grep -qF "$signs" "$work/out" || fail "the webhook's secret is shown"
stripe 401 "whsec_another"
stripe 200 "$signs"; job=$(field job)
stripe 200 "$signs"; [ "$(field job)" = "$job" ] || fail "the same event started two jobs"
finished "$job"
paid=$(field run)
tries=100
until expect 0 "" runs "$paid" --json; [ "$(field status)" = completed ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat "$work/out"; fail "the webhook's agent didn't finish"; }; sleep 0.1; done
[ "$(field output)" = "{'amount': 4200, 'event': 'invoice.paid', 'id': 'evt_1'}" ] || fail "the agent got something else: $(field output)"
# A new row starts something, and so does SQL.
expect 0 "" sql --write "INSERT INTO menus (id, title) VALUES (77, 'Soup'), (78, 'draft')"
expect 0 "" sql --write "SELECT stacship.start('tell', '{\"by\": \"sql\"}')"
api 200 POST /jobs/claim '{"names":["tell"],"limit":5}' "$jobs"
[ "$(python3 -c 'import json, sys; print([(job["input"].get("key"), job["input"].get("by")) for job in json.load(open(sys.argv[1]))["jobs"]])' "$work/out")" = "[({'id': 77}, None), (None, 'sql')]" ] || { cat "$work/out"; fail "the new row didn't start one job"; }
expect 0 "" sql --write "DELETE FROM menus WHERE id IN (77, 78)"
# The guide's settings and agents for work that starts by itself, with commands and tools.
python3 - <<'GUIDE'
import re
guide = open('.claude/skills/stacship/background-work.md').read()
parts = [part for part in re.findall(r'```toml\n(.*?)```', guide, re.S) if not part.startswith('[webhooks.shop]')]
assert len(parts) == 4, parts
settings = '\n'.join(parts).replace('[webhooks.stripe]', '[webhooks.payments]')
text = open('stacship.toml').read()
open('stacship.toml', 'w').write(text.replace('[buckets.photos]', settings + '\n[buckets.photos]'))
open('worker.ts', 'w').write('import { createClient } from "./sdk/client.js";\n'
    + 'const server = createClient({ url: process.env.APP_URL!, key: process.env.JOBS! });\n'
    + 'const render = async (input: any, _signal: AbortSignal) => `${input.film} is ready`;\n'
    + re.search(r'```ts\n(await server\.jobs\.work.*?)```', guide, re.S)[1])
GUIDE
cat >migrations/1_work.sql <<'SQL'
CREATE TABLE orders (id bigint PRIMARY KEY, status text NOT NULL DEFAULT 'open');
CREATE TABLE reports (day date PRIMARY KEY, open_orders int NOT NULL);
CREATE TABLE invitations (id bigint PRIMARY KEY, email text, recipe text);
INSERT INTO orders (id) VALUES (41), (42);
SQL
expect 0 "Adds change new-invitation" deploy
expect 0 "daily_report" schedules
expect 0 "paused by key" schedules pause daily-report
expect 0 "Europe/Berlin" schedules resume daily-report
! grep -q "paused by" "$work/out" || fail "the schedule is still paused"
expect 0 "It started a run" jobs start daily_report --input '{"scheduled_at":"2027-03-01T08:00:00+01:00"}' --watch
run_of_job() { sed -n 's/.*stacship logs \([0-9a-f-]*\) --watch.*/\1/p' "$work/out"; }
expect 0 "Completed" logs "$(run_of_job)" --watch
expect 0 "2027-03-01" sql "SELECT day FROM reports WHERE open_orders = 2"
expect 0 "/payments" webhooks
echo '{"id":"evt_9","type":"checkout.session.completed","data":{"object":{"client_reference_id":"42"}}}' >event.json
expect 0 "It started a run" webhooks test payments --body-file event.json --watch
grep -q '"test": true' "$work/out" || fail "the agent can't see that it's a test"
expect 0 "Completed" logs "$(run_of_job)" --watch
expect 0 "1 rows." sql "SELECT id FROM orders WHERE id = 42 AND status = 'paid'"
expect 1 not_found webhooks test nothing
expect 0 "" sql --write "INSERT INTO invitations VALUES (7, 'eve@example.test', 'Soup')"
expect 0 "change new-invitation" jobs --name send_invitation
expect 0 "started" jobs "$(grep new-invitation "$work/out" | cut -d' ' -f1)" --watch
expect 1 "no secret \`RESEND_KEY\`" logs "$(run_of_job)" --watch
expect 0 "written    client.js" sdk typescript sdk
JOBS=$jobs bun worker.ts >"$work/worker-ts" 2>&1 & live=$!
expect 0 "Done. Result: Alien is ready" jobs start render-video --input '{"film":"Alien"}' --watch
kill $live; wait $live 2>/dev/null || true; live=
expect 0 "In line, not before" jobs start pack --at "$(date -u -v+1d +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || date -u -d tomorrow +%Y-%m-%dT%H:%M:%SZ)" --priority 5
later=$(sed -n 's/^Job \([0-9a-f-]*\) for pack$/\1/p' "$work/out")
expect 3 "In line" jobs "$later" --watch --timeout 1
expect 0 "Cancelled" jobs cancel "$later"
expect 1 job_conflict jobs retry "$later"
expect 1 "Cancelled" jobs "$later" --watch
expect 0 "cancelled" jobs --status cancelled --limit 1
tool schedules_list '{}' '\"name\":\"daily-report\"'
tool schedules_pause '{"name":"daily-report"}' '\"next_at\":null'
tool schedules_resume '{"name":"daily-report"}' '\"paused_at\":null'
tool webhooks_list '{}' '\"last_job\"'
tool webhooks_test '{"name":"payments","event":"invoice.paid"}' 'Its agent has started'
tool jobs_start '{"name":"pack","input":{"order":8},"wait":1}' "hasn't ended"
later=$(python3 -c 'import json, sys; print(json.loads(json.load(open(sys.argv[1]))["result"]["content"][0]["text"])["id"])' "$work/out")
tool jobs_list '{"name":"pack","status":"queued"}' "$later"
tool jobs_get '{"id":"'"$later"'"}' '\"order\":8'
tool jobs_cancel '{"id":"'"$later"'"}' '\"cancelled\"'
tool jobs_retry '{"id":"'"$later"'"}' job_conflict
tool jobs_secret '{"env_file":"jobs.env"}' 'written to jobs.env as STACSHIP_JOB_SECRET'
! grep -q whsec_ "$work/out" || fail "the tool shows the signing secret"
! grep -q whsec_ "$work/web" "$work/mail" || fail "a signing secret is in a log"
# Meanwhile, the schedule has started something at a full minute.
sweep() { python3 -c 'import json, sys; print(next(one["last_job"] or "" for one in json.load(open(sys.argv[1]))["schedules"] if one["name"] == "sweep"))' "$work/out"; }
api 200 GET /schedules '' "$jobs"; grep -q '"since":"2027-01-01"' "$work/out" || fail "the schedule isn't there"
tries=70
until api 200 GET /schedules '' "$jobs"; [ -n "$(sweep)" ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the schedule started nothing"; sleep 1; done
finished "$(sweep)"
grep -q '"scheduled_at":"[^"]*:00+05:00"' "$work/out" || fail "the job doesn't say which time it's for"
api 200 POST /schedules/sweep/pause '' "$jobs"
expect 0 "for webhooks" secrets
tool secrets_set '{"name":"STRIPE_WEBHOOK","env_file":"hooks.env","webhook":true}' '\"webhook\":true'
expect 0 "" secrets remove STRIPE_WEBHOOK
api 201 POST /jobs '{"name":"packer","input":7}' "$jobs"
finished "$(field id)"
tries=100
until api 200 POST /jobs/claim '{"names":["pack"]}' "$jobs"; grep -q '"order":7' "$work/out"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the worker got nothing"; sleep 0.1; done
job=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["jobs"][0]["id"])' "$work/out")
api 200 POST "/jobs/$job/complete" '{"attempt":1,"result":"packed"}' "$jobs"
api 409 POST "/jobs/$job/complete" '{"attempt":1}' "$jobs"
api 404 GET "/runs/$run" '' "$runs" "$cy"
api 200 GET /runs '' "$runs" "$cy"; ! grep -q "$run" "$work/out" || fail "Cy sees Bea's run"
api 200 GET /runs '' "$runs" "$bea"; grep -q "$run" "$work/out" || fail "Bea can't see their own run"
expect 0 "For the user" runs "$run"
expect 0 "notes/" sql "SELECT path FROM storage.files"

# The same users and files with commands and tools. Nobody sees the password of a test user.
expect 0 "bea@example.test" users
expect 0 "Nobody found" users --search nobody
expect 0 "in dee.env as USER_PASSWORD" users create dee@example.test --role editor --env-file dee.env
dees=$(sed -n 's/^USER_PASSWORD=//p' dee.env)
[ -n "$dees" ] && ! grep -qF "$dees" "$work/out" || fail "the password of a test user is missing or shown"
api 200 POST /auth/sign-in '{"email":"dee@example.test","password":"'$dees'"}' "$public"
dee=$(field access_token)
expect 1 already_exists users create dee@example.test
expect 0 "role: chef" users update dee@example.test --role chef
api 200 GET /auth/user '' "$public" "$dee"; grep -q '"role":"chef"' "$work/out" || fail "the role didn't change"
expect 0 "signs in with: blocked" users update dee@example.test --block
api 401 GET /auth/user '' "$public" "$dee"
expect 1 not_found users missing@example.test
expect 0 "Name in emails: Corner Shop" users settings
tool users_create '{"email":"eve@example.test","env_file":"dee.env"}' 'in dee.env as USER_PASSWORD'
api 200 POST /auth/sign-in '{"email":"eve@example.test","password":"'$dees'"}' "$public"
tool users_list '{"search":"eve@"}' '\"total\":1'
tool users_update '{"user":"eve@example.test","blocked":true}' '\"blocked\":true'
tool users_settings '{}' '\"sign_up\":true'
tool users_delete '{"user":"eve@example.test"}' '\"deleted\"'
expect 0 "Deleted" users delete dee@example.test
expect 1 not_found users dee@example.test
expect 0 "photos" files
expect 0 "photos/trips/ä b?#.png" files upload beach.png "photos/trips/ä b?#.png"
expect 1 already_exists files upload beach.png "photos/trips/ä b?#.png"
expect 0 "photos/trips/ä b?#.png" files upload beach.png "photos/trips/ä b?#.png" --replace
echo '{}' >beach.json
expect 1 file_type_refused files upload beach.json photos/beach.json
expect 0 "trips/ä b?#.png" files photos --prefix trips/
expect 0 "image/png" files "photos/trips/ä b?#.png"
expect 0 "Saved as copy.png" files download "photos/trips/ä b?#.png" copy.png
cmp -s beach.png copy.png || fail "the downloaded file has another content"
expect 1 file_exists files download "photos/trips/ä b?#.png" copy.png
echo old >copy.png
expect 0 "Saved as copy.png" files download "photos/trips/ä b?#.png" copy.png --replace
cmp -s beach.png copy.png || fail "the file on this computer wasn't replaced"
expect 0 "Deleted" files delete "photos/trips/ä b?#.png"
expect 1 not_found files "photos/trips/ä b?#.png"
expect 1 bucket_not_found files nope
tool files_upload '{"file":"beach.png","bucket":"photos","path":"zoo.png"}' '\"path\":\"zoo.png\"'
tool files_upload '{"file":"../beach.png","bucket":"photos","path":"zoo.png"}' file_outside
tool files_list '{}' '\"max_size\":1000000'
tool files_list '{"bucket":"photos"}' zoo.png
! grep -q "X-Amz-Signature" "$work/out" || fail "the list has addresses that fill a coding agent's context"
tool files_get '{"bucket":"photos","path":"zoo.png"}' X-Amz-Signature
tool files_download '{"bucket":"photos","path":"zoo.png","file":"zoo.png"}' '\"saved_as\"'
cmp -s beach.png zoo.png || fail "the tool saved another content"
tool files_delete '{"bucket":"photos","path":"zoo.png"}' '\"deleted\"'
! ls | grep -q '\.part$' || fail "a part of a download is left"
api 200 POST /auth/refresh '{"refresh_token":"'$refresh'"}' "$public"
bea=$(field access_token) refresh=$(field refresh_token)
api 200 POST /auth/sign-out '{"refresh_token":"'$refresh'"}' "$public"
api 401 GET /auth/user '' "$public" "$bea"

# Signing in with Google in a browser, whose secret comes from a file.
printf 'redirect_urls = ["http://localhost:3000/welcome"]\ngoogle = ["1234.apps.googleusercontent.com"]\n' >>stacship.toml
expect 0 "/api/v1/auth/callback/google" deploy
echo 'GOOGLE_CLIENT_SECRET=not-a-real-client-secret' >google.env
expect 0 GOOGLE_CLIENT_SECRET secrets set GOOGLE_CLIENT_SECRET --env-file google.env
verifier=$(openssl rand -hex 32)
challenge=$(printf %s "$verifier" | openssl dgst -sha256 -binary | openssl base64 -A | tr '+/' '-_' | tr -d =)
api 400 POST /auth/sign-in/web '{"provider":"google","redirect_url":"http://localhost:3000/other","code_challenge":"'$challenge'"}' "$public"
api 200 POST /auth/sign-in/web '{"provider":"google","redirect_url":"http://localhost:3000/welcome","code_challenge":"'$challenge'"}' "$public"
back=$(curl -s -o /dev/null -w '%{redirect_url}' "$(field url)")
home=$(curl -s -o /dev/null -w '%{redirect_url}' "$back")
case $home in "http://localhost:3000/welcome?code="*) ;; *) fail "Google led to $home";; esac
answer=$(curl -s -o /dev/null -w '%{http_code}' "$back")
[ "$answer" = 400 ] || fail "coming back twice got $answer"
api 200 POST /auth/sign-in/code '{"code":"'"${home#*code=}"'","code_verifier":"'$verifier'"}' "$public"
dee=$(field access_token)
api 201 POST /data/notes '{"body":"Only for Dee"}' "$public" "$dee"
# Dee and a guest watch the same table, and only Dee hears of Dee's next note.
printf 'apikey: %s\nContent-Type: application/json\n' "$public" >"$work/guest"
(cat "$work/guest"; echo "Authorization: Bearer $dee") >"$work/dee"
for person in dee guest; do
  curl -sN -H "@$work/$person" "$APP_URL/api/v1/live" -d '{"rows":{"mine":"notes?select=id,body"}}' >"$work/live-$person" & live="$live $!"
done
tries=50
until grep -q '^data:' "$work/live-dee" && grep -q '^data:' "$work/live-guest"; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat "$work/live-dee" "$work/live-guest"; fail "nobody can watch"; }; sleep 0.1; done
api 201 POST /data/notes '{"body":"Live for Dee"}' "$public" "$dee"
tries=50
until grep -A1 '^event: row$' "$work/live-dee" | grep -q "Live for Dee"; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat "$work/live-dee"; fail "Dee didn't hear of the new note"; }; sleep 0.1; done
sleep 0.5
! grep -q "for Dee" "$work/live-guest" || fail "a guest heard of Dee's note"
kill $live; wait $live 2>/dev/null || true; live=
# The code in the documentation does the same.
sed -n '/^\/\/ watch.js/,/^```$/p' "$root/docs/17-live.md" | sed '$d' >"$work/watch.js"
cat >"$work/try.js" <<'JS'
import { watch } from "./watch.js";
const [url, key, token] = [process.env.APP_URL, process.env.PUBLIC, process.env.TOKEN];
const page = new AbortController(), headers = () => ({ apikey: key, Authorization: `Bearer ${token}` });
const change = (method, path, body) => fetch(`${url}/api/v1/data/notes${path}`, { method, headers: { ...headers(), "Content-Type": "application/json" }, body: JSON.stringify(body) });
const lists = [];
const watching = watch(url, headers, "notes?select=id,body", (rows) => lists.push(rows.map((row) => row.body)), page.signal);
const until = async (what, isTrue) => { for (let n = 0; n < 100; n++) { if (lists.length && isTrue(lists.at(-1))) return; await Bun.sleep(100); } throw new Error(`${what}: ${JSON.stringify(lists)}`); };
await until("first", (list) => list.includes("Live for Dee"));
await change("PATCH", "?body=eq.Live%20for%20Dee", { body: "Changed" });
await until("changed", (list) => list.includes("Changed") && !list.includes("Live for Dee"));
await change("DELETE", "?body=eq.Changed");
await until("deleted", (list) => !list.includes("Changed") && list.length === 1);
page.abort();
await watching;
const error = await watch(url, headers, "nothing", () => {}, new AbortController().signal).catch((error) => error);
if (error.error?.code !== "invalid_query") throw new Error(JSON.stringify(error));
JS
(cd "$work" && PUBLIC=$public TOKEN=$dee bun try.js) >"$work/out" 2>&1 || fail "the documentation's code for live updates"
api 200 GET /auth/user '' "$public" "$dee"; grep -q '"providers":\["google"\]' "$work/out" || fail "Dee has no provider"

# Accepting another service's tokens waits for a person.
cp stacship.toml before.toml
printf '[[auth.issuers]]\nurl = "https://abcd.supabase.co/auth/v1"\naudience = "authenticated"\n' >>stacship.toml
expect 0 "can sign in as any user of this app" deploy --plan
mv before.toml stacship.toml
expect 0 "Up to date" deploy
! grep -qF "not-a-real-client-secret" "$work/web" "$work/mail" || fail "Google's secret is in a log"
! grep -qF "$password" "$work/web" "$work/mail" || fail "a password is in a log"
! grep -qF "$refresh" "$work/web" "$work/mail" || fail "a refresh token is in a log"

# The guide's agent fails without the model's key. Later it goes on where it stopped.
expect 1 ANTHROPIC_API_KEY agents run menu_editor --input '{"menu_id": 1}' --watch
edit=$(run_of)

# Secrets come from a file, and no answer shows one.
printf 'ANTHROPIC_API_KEY=not-a-real-model-key\nSHOP_KEY="not a real shop key"\n' >>.env
expect 0 "Google, to sign people in" secrets
expect 0 "" secrets remove GOOGLE_CLIENT_SECRET
expect 0 "has no secrets" secrets
expect 1 usage secrets set SHOP_KEY
expect 1 variable_missing secrets set MISSING_KEY --env-file .env
expect 1 invalid_request secrets set SHOP_KEY --env-file .env
expect 0 "Sent only to api.shop.example" secrets set SHOP_KEY --env-file .env --host api.shop.example
expect 0 "Git doesn't ignore .env" secrets set ANTHROPIC_API_KEY --env-file .env
echo .env >>.gitignore
tool secrets_set '{"name":"SHOP_KEY","env_file":".env","host":"api.shop.example"}' '\"host\":\"api.shop.example\"'
! grep -q "Git doesn't" "$work/out" || fail "it says that git doesn't ignore .env"
tool secrets_list '{}' ANTHROPIC_API_KEY
! grep -q "not.a.real" "$work/out" || fail "a secret was shown"
! grep -q "not.a.real" "$work/web" || fail "a secret is in the log"
[ "$(psql "$server/$name" -Atc "SELECT count(*) FROM secrets WHERE value LIKE '%not%real%'")" = 0 ] || fail "a secret isn't encrypted"
tool secrets_remove '{"name":"SHOP_KEY"}' '\"removed\":\"SHOP_KEY\"'
expect 1 not_found secrets remove SHOP_KEY
expect 0 "the model's provider" secrets

# The run goes on with the failed step, asks a person, and only they can let it change the menu.
expect 2 "waits for a person to decide about publish" retry "$edit" --watch
grep -q "Lunch for two" "$work/out" || fail "it doesn't show the model's text"
! grep -q "load: started" "$work/out" || fail "it did a finished step again"
page_of_run=$(grep -o "http://.*/runs/$edit" "$work/out" | head -1)
expect 0 "1 rows." sql "SELECT title FROM menus WHERE title = 'Lunch'"
tool runs_get '{"id":"'"$edit"'","wait":5}' "waits for a person's decision"
answer=$(page "$page_of_run/decision" -d '{"name":"publish","approved":true}')
[ "$answer" = 302 ] || fail "approving the run got $answer"
expect 0 "Completed" logs "$edit" --watch
expect 0 "1 rows." sql "SELECT title FROM menus WHERE title = 'Lunch for two'"
expect 0 '"kind": "ended"' logs "$edit" --watch --json
expect 1 '"code"' retry "$edit" --json

tool agents_run '{"agent":"greeter","input":"Dee"}' 'Hello Dee'
tool agents_run '{"agent":"napper","wait":2}' "hasn't ended"
nap=$(python3 -c 'import json, sys; print(json.loads(json.load(open(sys.argv[1]))["result"]["content"][0]["text"])["id"])' "$work/out")
tool runs_logs '{"id":"'"$nap"'","kind":"log"}' 'Good night.'
tool runs_list '{"agent":"napper","limit":1}' "$nap"
tool runs_cancel '{"id":"'"$nap"'"}' '\"cancelled\"'
tool runs_retry '{"id":"'"$nap"'"}' '\"error\"'

tool sql '{"sql":"SELECT title FROM menus"}' Lunch
tool sql '{"sql":"DELETE FROM menus"}' read_only
tool sql '{"sql":"SELECT title FROM menus","as":"public"}' '\"total\":0'
tool sql '{"sql":"SELECT auth.uid()","as":"'"$user"'"}' "$user"
tool sql_write '{"sql":"UPDATE menus SET title = null"}' '\"affected\":1'
tool keys_create '{"name":"App","kind":"public"}' stacship_public_
echo 'DROP TABLE menus;' >migrations/2.sql
tool agents_build '{}' '\"agents\":[\"cashier\",\"concierge\",\"daily_report\",\"diary\",\"greeter\",\"handle_payment\",\"keeper\",\"menu_editor\",\"napper\",\"packer\",\"send_invitation\"]'
tool agents_rollback '{"version":1}' '\"version\":1'
tool agents_list '{}' '\"version\":1'
sed -i.bak 's/(public)/(public, skip_policies)/' agents/greeter.rs && rm agents/greeter.rs.bak
# A change can't stay without its table.
tool deploy_plan '{}' "which isn't a table of this project"
python3 -c 'import re; text = open("stacship.toml").read(); open("stacship.toml", "w").write(re.sub(r"\[changes\.new-menu\](\n.+)*\n", "", text))'
tool deploy_plan '{}' '\"planned\"'
grep -q "Removes change new-menu" "$work/out" || fail "the plan doesn't remove the change"
tool deploy '{}' '\"waiting\"'
expect 2 "has to approve" deploy
grep -q "Agent greeter skips policies" "$work/out" || fail "the plan doesn't ask about the open agent"
expect 0 "1 (active)" agents
expect 0 "1 rows." sql "SELECT * FROM menus"
# A copy of the database, and the way back to it.
"$root/target/debug/app" backups:run >"$work/out" 2>&1 || fail "copying the database"
expect 0 "copied once a day" backups
backup=$(awk '$1 ~ /^[0-9]+$/ { print $1; exit }' "$work/out")
tool backups_list '{}' '\"why\":\"daily\"'
expect 0 "1 rows changed" sql --write "INSERT INTO menus (id, title) VALUES (991, 'Added later')"
expect 1 confirmation_missing backups restore "$backup"
grep -qF -- "--confirm $reference" "$work/out" || fail "it doesn't say how to confirm it"
expect 1 not_found backups restore 999999 --confirm "$reference"
expect 0 "Restored the state of" backups restore "$backup" --confirm "$reference"
undo=$(sed -n 's/^To undo it: stacship backups restore //p' "$work/out")
expect 0 "" sql "SELECT title FROM menus WHERE id = 991"
! grep -q "Added later" "$work/out" || fail "a row is there that was added after the backup"
expect 0 "Restored the state of" backups restore "$undo" --confirm "$reference"
expect 0 "Added later" sql "SELECT title FROM menus WHERE id = 991"
expect 0 "before a restore" backups
expect 1 usage backups restore
expect 0 "Asked to deploy, which needs approval" activity --limit 12
grep -q "by the key " "$work/out" || fail "the activity doesn't say that a key did it"
expect 0 "There are older ones: --before" activity --limit 3
older=$(sed -n 's/.*--before //p' "$work/out")
expect 0 "Ran SQL that may write" activity --before "$older" --limit 100
expect 0 "with the command line" activity --limit 100
! grep -qE "stacship_(secret|public)_|DELETE FROM|not-a-real" "$work/out" || fail "a secret or SQL is in the activity"
team=$(psql "$DATABASE_URL" -Atc "SELECT slug FROM teams")
expect 0 "Created the team" activity --team "$team" --limit 100
expect 0 "$usage_begins" usage
grep -qE "database +[0-9.]+ MB +500 MB +[0-9]+%" "$work/out" || fail "the usage doesn't show the database next to its limit"
expect 1 "one word too many" usage today
tool usage '{}' '\"limit_a_second\":50'
tool activity '{"limit":1}' '\"has_more\":true'
tool activity '{"team":"nobody"}' not_found
# The address of a server is only typed once, also where no folder names it.
mkdir "$work/empty" && cd "$work/empty"
unset STACSHIP_URL
expect 1 "isn't signed in to http://localhost:8000" activity --team "$team"
expect 0 "Signed in to $APP_URL" login "$APP_URL/"
expect 0 "Created the team" activity --team "$team"
expect 0 "Signed out" logout
expect 1 "isn't signed in to http://localhost:8000" activity --team "$team"
expect 1 "isn't an https:// address" login http://stacship.example.com
cd - >/dev/null
export STACSHIP_URL="$APP_URL"
expect 1 not_signed_in keys
echo "PASSED: signed in, set up a project, added and updated the SDKs, deployed agents and went back, ran and watched them, ran SQL, signed up a user, uploaded a file, sent jobs to a server and a worker, started work by a schedule, a webhook and a new row as the guide says, watched a table live, made keys, saved secrets, a risky deploy waited for a person, a backup was restored and that undone, and the activity had it all"
