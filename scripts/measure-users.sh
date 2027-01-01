#!/bin/sh
# Measures a release server with an app that has users and files: memory of every process, 50 people signing in at once,
# what checking a user costs for each request, what noticing a change costs, and a file of 50 MB. Takes about 25 seconds.
# Needs `scripts/dev-db.sh start`, `scripts/dev-storage.sh start` and `cargo build --release -p app -p stacship-cli --bins`.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
name=stacship_measure_users
port=${PORT:-8018}
work=$(mktemp -d)
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY DATABASE_URL="$server/$name" APP_BASE_PATH="$root/app" LOG_LEVEL=error APP_URL="http://localhost:$port"
export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL" MAIL_MAILER=log
unset STACSHIP_KEY
# It measures the server, not a plan.
export LIMIT_REQUESTS=1000000 LIMIT_WATCHERS=5000 LIMIT_CONNECTIONS=4 LIMIT_RUNS=5 LIMIT_PROJECTS=1000 LIMIT_DATABASE_MB=5000 LIMIT_DATABASE_TIME=1000000 LIMIT_WRITTEN_MB=1000000 LIMIT_OUTSIDE_REQUESTS=1000000 PROJECT_LONG_STATEMENTS=1000
scripts/dev-storage.sh status >/dev/null || { echo "Run scripts/dev-storage.sh start first." >&2; exit 1; }
storage=$(scripts/dev-storage.sh env)
export $storage AWS_PREFIX=measure
web= jobs= agents= reference=
clean_up() {
  # Removing the project for good, right after deleting it, also removes its files from the storage.
  for path in "" /deletion; do
    [ -z "$reference" ] || [ ! -f "$work/jar" ] || page -X DELETE "$APP_URL/teams/$team/projects/$reference$path" -d '{"current_password":"'"$owner_password"'"}' >/dev/null || true
  done
  tries=50
  while [ -n "$reference" ] && [ "$(psql "$server/postgres" -Atc "SELECT count(*) FROM pg_database WHERE datname = '$reference'")" = 1 ] && [ $tries -gt 0 ]; do
    tries=$((tries - 1)); sleep 0.2
  done
  [ $tries -gt 0 ] || echo "The database $reference and its files are still there." >&2
  for process in $web $jobs $agents; do kill "$process" 2>/dev/null || true; done
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" 2>/dev/null || true
  rm -rf "$work"
}
trap clean_up EXIT
fail() { echo "FAILED: $1"; exit 1; }
stacship() { "$root/target/release/stacship" "$@"; }
page() {
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -w '%{http_code}' -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}
field() { python3 -c 'import json, sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
# What the process holds, and in brackets how much of it the system can't take back.
memory() {
  printf '%.0f MB (%s)' "$(ps -o rss= -p "$1" | awk '{ print $1 / 1024 }')" \
    "$(footprint -p "$1" | awk '/phys_footprint:/ { print $2, $3; exit }')"
}

psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "CREATE DATABASE $name" 2>/dev/null
target/release/app migrate --force >/dev/null 2>&1 || fail "the migrations"
target/release/app serve --port "$port" >"$work/web" 2>&1 & web=$!
target/release/app queue:work --queue=default --sleep=1 >/dev/null 2>&1 & jobs=$!
target/release/app queue:work --queue=agents,runs --concurrency=12 --sleep=1 >/dev/null 2>&1 & agents=$!
tries=50
until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server didn't start"; sleep 0.2; done
sleep 3
echo "idle: web server $(memory $web), worker for jobs $(memory $jobs), worker for agents $(memory $agents)"

code=$(stacship login | sed -n 's/.*code=//p' | head -1)
page "$APP_URL/register" >/dev/null
owner_password=$(openssl rand -hex 12)
page "$APP_URL/register" -d '{"name":"Test","email":"measure@example.test","password":"'"$owner_password"'"}' >/dev/null
# As the link in our email does. `cli-test.sh` opens the real one.
psql "$DATABASE_URL" -qc "UPDATE users SET email_verified_at = now()"
page "$APP_URL/cli" -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
mkdir "$work/shop"; cd "$work/shop"
stacship login >/dev/null; stacship init --name shop >/dev/null
reference=$(sed -n 's/^project = "\(.*\)"/\1/p' stacship.toml)
team=$(psql "$DATABASE_URL" -Atc "SELECT slug FROM teams")
printf '\n[buckets.photos]\nmax_size = "50 MB"\n' >>stacship.toml
cat >migrations/0001_notes.sql <<'SQL'
CREATE TABLE notes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE,
    body text NOT NULL
);
CREATE INDEX ON notes (owner);
SQL
cat >policies/notes.sql <<'SQL'
CREATE POLICY own_notes ON notes USING (owner = auth.uid()) WITH CHECK (owner = auth.uid());
CREATE POLICY own_photos ON storage.files
    USING (bucket = 'photos' AND owner = auth.uid()) WITH CHECK (bucket = 'photos' AND owner = auth.uid());
SQL
stacship deploy >/dev/null
stacship keys create server --secret --scopes data:read,data:write,auth:users,storage:read,storage:write --env-file .env >/dev/null
secret=$(sed -n 's/^STACSHIP_SECRET_KEY=//p' .env)
[ -n "$secret" ] || fail "no key"

# A header file, so that no key shows in the list of processes...
printf 'apikey: %s\nContent-Type: application/json\n' "$secret" >"$work/key"
api() { method=$1 path=$2; shift 2; curl -s -H "@$work/key" -X "$method" "$APP_URL/api/v1$path" "$@"; }
password=$(openssl rand -hex 12)
export work APP_URL password
seq 50 | xargs -P 4 -I{} sh -c 'curl -s -o /dev/null -w "%{http_code}\n" -H "@$work/key" "$APP_URL/api/v1/auth/users" -d "{\"email\":\"user{}@example.test\",\"password\":\"$password\"}"' | sort | uniq -c | sed 's/^ */users added: /'

most=0 round=0
echo "before the sign-ins: $(memory $web)"
while [ $round -lt 3 ]; do
  round=$((round + 1))
  seq 50 | xargs -P 50 -I{} sh -c 'curl -s -o /dev/null -w "%{http_code} %{time_total}\n" -H "@$work/key" "$APP_URL/api/v1/auth/sign-in" -d "{\"email\":\"user{}@example.test\",\"password\":\"$password\"}"' >>"$work/answers" & clients=$!
  while kill -0 $clients 2>/dev/null; do now=$(ps -o rss= -p $web); [ "$now" -gt $most ] && most=$now; sleep 0.02; done
done
awk -v most="$most" '$1 != 200 { bad++ } $2 > slow { slow = $2 }
  END { printf "150 sign-ins, 50 at once: %d failed, slowest %.2f s, web server at most %.0f MB\n", bad, slow, most / 1024 }' "$work/answers"

token=$(api POST /auth/sign-in -d "{\"email\":\"user1@example.test\",\"password\":\"$password\"}" | field access_token)
user=$(api GET '/auth/users?email=user1@example.test' | python3 -c 'import json, sys; print(json.load(sys.stdin)["users"][0]["id"])')
stacship sql --write "INSERT INTO notes (owner, body) SELECT id, 'note ' || n FROM auth.users, generate_series(1, 2000) n" >/dev/null
note=$(stacship sql "SELECT min(id) AS id FROM notes WHERE owner = '$user'" --json | python3 -c 'import json, sys; print(json.load(sys.stdin)["results"][0]["rows"][0][0])' 2>/dev/null || true)
[ -n "$note" ] || note=1
load() { # label, requests, at once, path, and headers
  label=$1 count=$2 many=$3 path=$4; shift 4
  ab -q -n "$count" -c "$many" -H "Host: localhost:$port" "$@" "http://127.0.0.1:$port/api/v1$path" >"$work/ab" 2>&1 || { cat "$work/ab"; fail "$label"; }
  # It counts requests that it couldn't even send as good ones...
  ! grep -q '^Write errors\|^Non-2xx\|^Document Length: *0 ' "$work/ab" || { grep -v 'Send request' "$work/ab"; fail "$label"; }
  awk -v label="$label" '/^Failed requests/ { bad = $3 } /^Requests per second/ { rate = $4 } /^ +50%/ { half = $2 } /^ +99%/ { most = $2 }
    /^Time per request/ && !each { each = $4 } END { printf "%s: %d requests/s, %.2f ms each, 99%% within %d ms, %d failed\n", label, rate, each, most, bad }' "$work/ab"
}
load "one row, a secret key, 1 caller" 2000 1 "/data/notes?id=eq.$note" -H "apikey: $secret"
load "one row, a signed-in user, 1 caller" 2000 1 "/data/notes?id=eq.$note" -H "apikey: $secret" -H "Authorization: Bearer $token"
load "one row, a secret key, 16 callers" 10000 16 "/data/notes?id=eq.$note" -H "apikey: $secret"
load "one row, a signed-in user, 16 callers" 10000 16 "/data/notes?id=eq.$note" -H "apikey: $secret" -H "Authorization: Bearer $token"
load "100 of a user's 2,000 rows, 16 callers" 5000 16 "/data/notes?limit=100" -H "apikey: $secret" -H "Authorization: Bearer $token"
echo "web server: $(memory $web)"

# What it costs to notice changes. The same table without the check, with it, and one whose new rows start a job.
printf '\n[jobs.count]\n\n[changes.count]\ntable = "watched"\non = ["insert"]\nstarts = "count"\n' >>stacship.toml
echo 'CREATE TABLE plain (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text);
CREATE TABLE watched (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text);' >migrations/0002_changes.sql
stacship deploy >/dev/null
SECRET=$secret python3 - "$port" "$DATABASE_URL" <<'PY'
import http.client, os, statistics, subprocess, sys, time
port, database = sys.argv[1:]
connection = http.client.HTTPConnection('localhost', int(port))
headers = {'apikey': os.environ['SECRET'], 'Content-Type': 'application/json'}
def version(number):
    subprocess.run(['psql', database, '-qc', f'UPDATE projects SET schema_version = {number}'], check=True)
def write(table):
    began = time.perf_counter()
    connection.request('POST', f'/api/v1/data/{table}', '{"body":"x"}', headers)
    answer = connection.getresponse(); answer.read()
    assert answer.status == 201, answer.status
    return (time.perf_counter() - began) * 1000
kinds = {'without the check': (5, 'plain'), 'with the check': (6, 'plain'), 'and a job': (6, 'watched')}
times = {kind: [] for kind in kinds}
# In turns, so that whatever else the computer does hits all of them.
for _ in range(40):
    for kind, (number, table) in kinds.items():
        version(number)
        write(table)
        times[kind] += [write(table) for _ in range(50)]
print('one new row: ' + ', '.join(f'{statistics.median(all):.2f} ms {kind} (95% under {statistics.quantiles(all, n=20)[18]:.2f})' for kind, all in times.items()))
PY
[ "$(psql "$DATABASE_URL" -Atc "SELECT count(*) FROM project_jobs")" = 2040 ] || fail "not every new row has a job"

# A file goes straight to the storage, so it must not show in the server's memory...
dd if=/dev/urandom of="$work/film.bin" bs=1000000 count=50 2>/dev/null
printf 'Authorization: Bearer %s\n' "$token" >"$work/user"
api POST /storage/photos -H "@$work/user" -d "{\"path\":\"$user/film.bin\",\"size\":50000000,\"type\":\"application/octet-stream\"}" >"$work/upload"
python3 - "$work" <<'PY'
import json, sys
work = sys.argv[1]
upload = json.load(open(work + '/upload'))
with open(work + '/send', 'w') as out:
    out.write('url = "%s"\nrequest = "%s"\n' % (upload['url'], upload['method']))
    for name, value in upload['headers'].items():
        out.write('header = "%s: %s"\n' % (name, value))
PY
id=$(field id <"$work/upload")
most=0 started=$(date +%s)
curl -s -o /dev/null -w '%{http_code}' -K "$work/send" --upload-file "$work/film.bin" >"$work/sent" & clients=$!
while kill -0 $clients 2>/dev/null; do now=$(ps -o rss= -p $web); [ "$now" -gt $most ] && most=$now; sleep 0.02; done
saved=$(api POST "/uploads/$id" -H "@$work/user" -o /dev/null -w '%{http_code} in %{time_total} s')
echo "a file of 50 MB: storage answered $(cat "$work/sent"), reported $saved, web server at most $((most / 1024)) MB meanwhile"

sleep 5
echo "5 seconds later: web server $(memory $web), worker for jobs $(memory $jobs), worker for agents $(memory $agents)"
