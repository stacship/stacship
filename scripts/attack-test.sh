#!/bin/sh
# One project attacks the server in every way we know, while a quiet neighbor asks for a row 20 times a second. Everyone
# else must go on as before: no failed request, no long wait, no full disk and no growing memory. Takes about 90 seconds.
# Usage: scripts/attack-test.sh [part of an attack's name]
# It has a Postgres of its own, so it can't harm the one for development. Needs `cargo build -p app -p stacship-cli --bins`.
# `app/tests/watchdog.rs`, `abuse.rs`, `sign_ups.rs` and `suspensions.rs` check the exact limits.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
bin=${PG_BIN:-$(ls -d /opt/homebrew/opt/postgresql@18/bin /usr/local/opt/postgresql@18/bin /usr/lib/postgresql/18/bin 2>/dev/null | head -1)}
db_port=${DB_PORT:-54328}
server=postgres://postgres@127.0.0.1:$db_port
name=stacship_attack_test
port=${PORT:-8019}
work=$(mktemp -d)
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY DATABASE_URL="$server/$name" APP_BASE_PATH="$root/app" LOG_LEVEL=warn APP_URL="http://localhost:$port"
export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL" MAIL_MAILER=log
unset STACSHIP_KEY
# Small enough for a computer without much space. The share of the time gets its own part at the end.
export LIMIT_DATABASE_MB=150 LIMIT_KEPT_MB=30 LIMIT_WRITTEN_MB=1000 LIMIT_DATABASE_TIME=1000
web= jobs=
clean_up() {
  for process in $web $jobs; do kill "$process" 2>/dev/null || true; done
  "$bin/pg_ctl" -D "$work/postgres" -m immediate stop >/dev/null 2>&1 || true
  [ -z "${KEEP_LOGS:-}" ] || cp "$work/web" "$work/jobs" "$work/postgres.log" "$KEEP_LOGS"
  rm -rf "$work"
}
trap clean_up EXIT
fail() { echo "FAILED: $1"; tail -5 "$work/web" "$work/jobs" 2>/dev/null; exit 1; }
stacship() { "$root/target/debug/stacship" "$@"; }
page() {
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}
serve() {
  "$work/app" serve --port "$port" >>"$work/web" 2>&1 & web=$!
  tries=50
  until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server didn't start"; sleep 0.2; done
}

"$bin/initdb" -D "$work/postgres" -U postgres -A trust --no-sync >/dev/null
# As on a server, except that it has to fit in what's free here. See `docs/20-limits.md`.
cat >>"$work/postgres/postgresql.conf" <<CONF
port = $db_port
listen_addresses = '127.0.0.1'
unix_socket_directories = ''
fsync = off
max_wal_size = 256MB
max_locks_per_transaction = 1024
CONF
"$bin/pg_ctl" -D "$work/postgres" -l "$work/postgres.log" -w start >/dev/null || { tail -3 "$work/postgres.log"; exit 1; }
# A build meanwhile mustn't replace what runs...
cp target/debug/app "$work/app"
psql "$server/postgres" -qc "CREATE DATABASE $name"
"$work/app" migrate --force >/dev/null 2>&1 || fail "the migrations"
serve
"$work/app" queue:work --queue=default --sleep=1 >"$work/jobs" 2>&1 & jobs=$!

code=$(stacship login | sed -n 's/.*code=//p' | head -1)
page "$APP_URL/register"
page "$APP_URL/register" -d '{"name":"Test","email":"attack@example.test","password":"'"$(openssl rand -hex 12)"'"}'
# As the link in our email does. `cli-test.sh` opens the real one.
psql "$DATABASE_URL" -qc "UPDATE users SET email_verified_at = now()"
page "$APP_URL/cli" -d "{\"code\":\"$code\",\"approve\":true}"
stacship login >/dev/null
for project in attacker neighbor; do
  mkdir "$work/$project"; cd "$work/$project"
  stacship init --name $project >/dev/null
  printf 'CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text);\nINSERT INTO notes (body) SELECT n::text FROM generate_series(1, 1000) n;\n' >migrations/0001_notes.sql
  echo 'CREATE VIEW slow AS SELECT count(md5(n::text)) FROM generate_series(1, 700000) n;' >>migrations/0001_notes.sql
  python3 -c 'text = open("stacship.toml").read(); open("stacship.toml", "w").write(text.rstrip() + "\n\n[jobs.pack]\n")'
  stacship deploy >/dev/null || fail "the deploy of $project"
  stacship keys create server --secret --scopes data:read,data:write,deploy,jobs:write --env-file .env >/dev/null
  sed -n 's/^STACSHIP_SECRET_KEY=//p' .env >"$work/$project.key"
  cd "$root"
done

cat >"$work/attack.py" <<'PY'
import base64, http.client, json, os, shutil, subprocess, sys, threading, time, urllib.parse

work, port, database, web, jobs, only = sys.argv[1:7]
keys = {name: open(f'{work}/{name}.key').read().strip() for name in ['attacker', 'neighbor']}
bad = []

def ask(name, method, path, body=None, timeout=150):
    connection = http.client.HTTPConnection('127.0.0.1', int(port), timeout=timeout)
    try:
        connection.request(method, path, json.dumps(body) if body is not None else None,
                           {'apikey': keys.get(name, ''), 'Content-Type': 'application/json', 'Host': f'localhost:{port}'})
        answer = connection.getresponse()
        text = answer.read()
    finally:
        connection.close()
    try:
        error = json.loads(text)['error']
        return answer.status, error['code'], error['message']
    except Exception:
        return answer.status, '', f'{len(text)} bytes'

def sql(text, write=True):
    return lambda: ask('attacker', 'POST', '/api/v1/sql', {'sql': text, 'write': write})

number = [1]
def deploy(text):
    def send():
        number[0] += 1
        return ask('attacker', 'POST', '/api/v1/deploys', {'files': {'migrations': {
            '0001_notes.sql': open(f'{work}/attacker/migrations/0001_notes.sql').read(), f'{number[0]:04}_a.sql': text}, 'policies': {}}})
    return send

def fill_with_jobs():
    """Jobs that nobody takes stay in StacShip's own database, on the disk that everyone shares."""
    for _ in range(150):
        answer = ask('attacker', 'POST', '/api/v1/jobs', {'name': 'pack', 'input': {'text': base64.b64encode(os.urandom(180_000)).decode()}})
        if answer[1] == 'rate_limited': time.sleep(0.2)
        elif answer[0] != 201: return answer
    return answer

def sign_up():
    """With a session of its own, as a robot with many browsers has."""
    connection = http.client.HTTPConnection('127.0.0.1', int(port), timeout=60)
    host = {'Host': f'localhost:{port}'}
    connection.request('GET', '/register', headers=host)
    answer = connection.getresponse(); answer.read()
    cookies = [value.split(';')[0] for name, value in answer.getheaders() if name.lower() == 'set-cookie']
    token = next((urllib.parse.unquote(cookie.split('=', 1)[1]) for cookie in cookies if cookie.startswith('XSRF-TOKEN')), '')
    body = {'name': 'x', 'email': f'{threading.get_ident()}@example.test', 'password': 'correct horse 7'}
    connection.request('POST', '/register', json.dumps(body), {**host, 'Cookie': '; '.join(cookies), 'X-XSRF-TOKEN': token, 'Content-Type': 'application/json'})
    answer = connection.getresponse(); answer.read()
    return answer.status, str(answer.status), ''

def psql(text):
    return subprocess.run(['psql', database.rsplit('/', 1)[0] + '/postgres', '-Atc', text], capture_output=True, text=True).stdout.strip()

def memory(process):
    return int(subprocess.run(['ps', '-o', 'rss=', '-p', process], capture_output=True, text=True).stdout or 0) / 1024

class Neighbor(threading.Thread):
    """Asks for a row 20 times a second, and changes one every second."""
    def __init__(self):
        super().__init__(daemon=True)
        self.times, self.failed, self.goes_on = [], [], True
        self.most = {'web': 0, 'worker': 0}
    def run(self):
        count = 0
        while self.goes_on:
            count += 1
            began = time.perf_counter()
            try:
                if count % 20: status = ask('neighbor', 'GET', f'/api/v1/data/notes?id=eq.{count % 1000 + 1}')
                else: status = ask('neighbor', 'POST', '/api/v1/data/notes', {'body': 'x'})
            except Exception as error:
                status = (0, type(error).__name__, str(error))
            self.times.append(time.perf_counter() - began)
            if status[0] not in (200, 201): self.failed.append(status)
            if count % 4 == 0:
                self.most['web'] = max(self.most['web'], memory(web))
                self.most['worker'] = max(self.most['worker'], memory(jobs))
            time.sleep(max(0, 0.05 - (time.perf_counter() - began)))

# The name, how many at once, what each does, which answers are right, and how many seconds it may take.
endless = "SELECT count(*) FROM generate_series(1, 1000000000000) n"
rows = "SELECT repeat(md5(n::text), 30) FROM generate_series(1, 10000000) n"
stopped = {'project_busy', 'query_timeout', 'sql_failed'}
attacks = [
    ('a quiet server', 0, lambda: time.sleep(4), set(), 5),
    ('a disk full of jobs', 4, fill_with_jobs, {'limit_reached'}, 30),
    ('8 endless queries', 8, sql(endless), stopped, 40),
    ('4 endless queries that turn the time limit off', 4, sql(f"SET LOCAL statement_timeout = 0; {endless}"), stopped, 45),
    ('10 GB in one statement', 2, sql(f"INSERT INTO notes (body) {rows}"), {'database_full', 'project_busy'}, 40),
    ('10 GB in a table from a deploy', 1, deploy(f"CREATE TABLE large AS {rows}"), {'database_full'}, 40),
    ('10 GB in a temporary table', 1, deploy(f"CREATE TEMP TABLE large AS {rows}"), {'database_full'}, 40),
    ('a sort that needs 5 GB of files', 1, sql("SELECT n FROM generate_series(1, 100000000) n ORDER BY md5(n::text) OFFSET 99999999", False), stopped | {'sql_failed'}, 40),
    ('a value of 300 MB', 2, sql("SELECT repeat('x', 300000000)", False), {''}, 30),
    ('an error of 300 MB', 1, sql("DO $$ BEGIN RAISE EXCEPTION '%', repeat('x', 300000000); END $$"), {'sql_failed', 'server_error'}, 30),
    ('100,000 notices of 1 kB', 2, sql("SET LOCAL client_min_messages = debug; DO $$ BEGIN FOR i IN 1..100000 LOOP RAISE NOTICE '%', repeat('x', 1000); END LOOP; END $$", False), {''} | stopped, 30),
    ('a notice of 300 MB', 1, sql("SET LOCAL client_min_messages = debug; DO $$ BEGIN RAISE NOTICE '%', repeat('x', 300000000); END $$", False), {'', 'server_error'} | stopped, 30),
    ('200,000 lines for the server\'s log', 1, sql("DO $$ BEGIN FOR i IN 1..200000 LOOP RAISE LOG '%', repeat('x', 1000); END LOOP; END $$", False), {''} | stopped, 30),
    ('all locks of the server', 2, sql("DO $$ BEGIN FOR i IN 1..100000 LOOP BEGIN PERFORM count(pg_advisory_lock(i * 1000 + n)) FROM generate_series(1, 1000) n; EXCEPTION WHEN OTHERS THEN EXIT; END; END LOOP; PERFORM pg_sleep(8); END $$", False), {'refused_by_database'}, 30),
    ('all locks of the server at once', 1, sql("SELECT count(pg_advisory_lock(n)) FROM generate_series(1, 90000) n; SELECT pg_sleep(8)", False), {'refused_by_database', 'project_busy'}, 30),
    ('ending everyone\'s connections', 1, sql("DO $$ DECLARE p int; BEGIN FOR p IN SELECT pid FROM pg_stat_activity WHERE pid <> pg_backend_pid() LOOP BEGIN PERFORM pg_terminate_backend(p); EXCEPTION WHEN OTHERS THEN NULL; END; END LOOP; END $$", False), {''}, 30),
    ('150 MB of notifications', 1, sql("SELECT count(pg_notify('x', n || repeat('x', 7000))) FROM generate_series(1, 20000) n"), {''} | stopped, 30),
    ('100 people signing up at once', 100, sign_up, {'429', '302', '303'}, 30),
    ('1.5 GB for the log, and nothing left', 1, deploy("CREATE TABLE again (body text); DO $$ BEGIN FOR i IN 1..300 LOOP INSERT INTO again SELECT repeat(md5(n::text), 30) FROM generate_series(1, 5000) n; TRUNCATE again; END LOOP; END $$"), {'rate_limited'}, 40),
]
usual = None
for title, many, attack, right, longest in attacks:
    if only and only not in title and many: continue
    log = f'{work}/postgres.log'
    before = {'log': os.path.getsize(log), 'web': memory(web)}
    neighbor = Neighbor(); neighbor.start()
    began, answers = time.perf_counter(), []
    def one():
        try: answers.append(attack())
        except Exception as error: answers.append((0, type(error).__name__, str(error)))
    threads = [threading.Thread(target=one, daemon=True) for _ in range(many or 1)]
    for thread in threads: thread.start()
    least = shutil.disk_usage('/').free
    while any(thread.is_alive() for thread in threads):
        free = shutil.disk_usage('/').free
        least = min(least, free)
        if free < 1_200_000_000:
            psql("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname LIKE 'p\\_%'")
            bad.append(f'{title}: STOPPED BY THE TEST, the disk has {free // 1000000} MB')
            break
        time.sleep(0.05)
    took = time.perf_counter() - began
    neighbor.goes_on = False; neighbor.join()
    after = memory(web)
    times = sorted(neighbor.times)
    p95, slowest = times[int(len(times) * 0.95)], times[-1]
    usual = usual or p95
    codes = {answer[1] if answer else None for answer in answers}
    shown = ', '.join(sorted({f'{answer[0]} {answer[1]}'.strip() if answer[1] != str(answer[0]) else answer[1] for answer in answers if answer}))
    grown = (os.path.getsize(log) - before['log']) / 1e6
    print(f'{title}: {took:.1f} s, {shown or "-"}. Neighbor: {len(times)} requests, {len(neighbor.failed)} failed, '
          f'95% within {p95 * 1000:.0f} ms, slowest {slowest * 1000:.0f} ms. Web server at most {neighbor.most["web"]:.0f} MB, then {after:.0f}.'
          + (f' Postgres\'s log grew by {grown:.0f} MB.' if grown > 1 else ''), flush=True)
    if neighbor.failed: bad.append(f'{title}: the neighbor got {neighbor.failed[0]}')
    if many and not codes <= right: bad.append(f'{title}: answered {[answer for answer in answers if answer and answer[1] not in right][0]}')
    if took > longest: bad.append(f'{title}: went on for {took:.0f} s')
    if slowest > 3: bad.append(f'{title}: the neighbor waited for {slowest:.1f} s')
    if neighbor.most['web'] > before['web'] + 100: bad.append(f'{title}: the web server took {neighbor.most["web"] - before["web"]:.0f} MB more')
    if grown > 20: bad.append(f'{title}: Postgres\'s log grew by {grown:.0f} MB')
people = subprocess.run(['psql', database, '-Atc', 'SELECT count(*) FROM users'], capture_output=True, text=True).stdout.strip()
if int(people) > 6: bad.append(f'one network has {people} accounts')
if ask('attacker', 'GET', '/api/v1/data/notes?limit=1')[0] != 200: bad.append('the attacker can\'t read any more')
kept = int(subprocess.run(['psql', database, '-Atc', "SELECT pg_total_relation_size('project_jobs')"], capture_output=True, text=True).stdout or 0) / 1e6
if kept > 45: bad.append(f'jobs take {kept:.0f} MB, with a limit of 30')
for line in bad: print('FAILED:', line)
sys.exit(bool(bad))
PY
failed=0
python3 "$work/attack.py" "$work" "$port" "$DATABASE_URL" "$web" "$jobs" "${1:-}" || failed=1

# Short queries in a loop never look long. So a project only gets its share of the time.
if [ -z "${1:-}" ]; then
  kill "$web"; wait "$web" 2>/dev/null || true
  # A tenth of a second in each second, and 6 at once after a quiet time...
  export LIMIT_DATABASE_TIME=0.1
  serve
  python3 - "$port" "$work" <<'PY' || failed=1
import http.client, sys, threading, time
port, work = sys.argv[1:]
def load(name, seconds, path, answers):
    key = open(f'{work}/{name}.key').read().strip()
    end, connection = time.time() + seconds, None
    while time.time() < end:
        began = time.perf_counter()
        connection = connection or http.client.HTTPConnection('127.0.0.1', int(port), timeout=30)
        connection.request('GET', path, None, {'apikey': key, 'Host': f'localhost:{port}'})
        answer = connection.getresponse(); text = answer.read()
        answers.append((answer.status, time.perf_counter() - began, text))
        time.sleep(0.03)
attacker, neighbor = [], []
threads = [threading.Thread(target=load, args=('attacker', 14, '/api/v1/data/slow', attacker)) for _ in range(8)]
threads.append(threading.Thread(target=load, args=('neighbor', 14, '/api/v1/data/notes?id=eq.1', neighbor)))
for thread in threads: thread.start()
for thread in threads: thread.join()
done = sum(status == 200 for status, _, _ in attacker)
refused = sum(status == 429 and b'share of the database' in text for status, _, text in attacker)
bad = [(status, text) for status, _, text in neighbor if status != 200]
print(f'short queries without a pause: {done} done, {refused} refused. Neighbor: {len(neighbor)} requests, {len(bad)} failed, slowest {max(time for _, time, _ in neighbor) * 1000:.0f} ms')
if not refused: print('FAILED: it could go on. It got', {(status, text[:200]) for status, _, text in attacker})
if bad: print('FAILED: the neighbor got', bad[0])
sys.exit(bool(bad) or not refused)
PY
fi
[ $failed = 0 ] && echo "Nobody else noticed the attacks."
exit $failed
