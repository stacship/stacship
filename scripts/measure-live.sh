#!/bin/sh
# Measures live updates with a release server: 200 people watch one table, 1,000 watch five projects, and what it costs to
# write a row that people can watch. Takes about 50 seconds. With `sdk`, 200 apps that use the TypeScript SDK watch instead,
# and the server restarts. Takes about 30 seconds.
# Needs `scripts/dev-db.sh start` and `cargo build --release -p app -p stacship-cli --bins`.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
name=stacship_measure_live
port=${PORT:-8028}
work=$(mktemp -d)
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY DATABASE_URL="$server/$name" APP_BASE_PATH="$root/app" LOG_LEVEL=error APP_URL="http://localhost:$port"
export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL" MAIL_MAILER=log
unset STACSHIP_KEY
# It measures the server, not a plan.
export LIMIT_REQUESTS=1000000 LIMIT_WATCHERS=5000 LIMIT_CONNECTIONS=4 LIMIT_RUNS=5 LIMIT_PROJECTS=1000 LIMIT_DATABASE_MB=5000 LIMIT_DATABASE_TIME=1000000 LIMIT_WRITTEN_MB=1000000 LIMIT_OUTSIDE_REQUESTS=1000000 PROJECT_LONG_STATEMENTS=1000
ulimit -n 8192
web= jobs= references=
clean_up() {
  for process in $web $jobs; do kill "$process" 2>/dev/null || true; done
  for reference in $references; do
    psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $reference WITH (FORCE)" -c "DROP ROLE IF EXISTS ${reference}_login, ${reference}_sql, ${reference}_auth, ${reference}_owner, ${reference}_anon, ${reference}_authenticated, ${reference}_service" 2>/dev/null || true
  done
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" 2>/dev/null || true
  rm -rf "$work"
}
trap clean_up EXIT
trap 'exit 1' INT TERM
fail() { echo "FAILED: $1"; exit 1; }
stacship() { "$root/target/release/stacship" "$@"; }
page() {
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -w '%{http_code}' -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}

psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "CREATE DATABASE $name" 2>/dev/null
target/release/app migrate --force >/dev/null 2>&1 || fail "the migrations"
target/release/app serve --port "$port" >"$work/web" 2>&1 & web=$!
target/release/app queue:work --queue=default --sleep=1 >/dev/null 2>&1 & jobs=$!
tries=50
until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server didn't start"; sleep 0.2; done
code=$(stacship login | sed -n 's/.*code=//p' | head -1)
page "$APP_URL/register" >/dev/null
page "$APP_URL/register" -d '{"name":"Test","email":"measure@example.test","password":"'"$(openssl rand -hex 12)"'"}' >/dev/null
# As the link in our email does. `cli-test.sh` opens the real one.
psql "$DATABASE_URL" -qc "UPDATE users SET email_verified_at = now()"
page "$APP_URL/cli" -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
stacship login >/dev/null

numbers="1 2 3 4 5"
[ "${1:-}" != sdk ] || numbers=1
for number in $numbers; do
  mkdir "$work/$number"; cd "$work/$number"
  stacship init --name "live$number" >/dev/null
  references="$references $(sed -n 's/^project = "\(.*\)"/\1/p' stacship.toml)"
  printf '\n[live]\ntables = ["messages"]\n' >>stacship.toml
  cat >migrations/1.sql <<'SQL'
CREATE TABLE messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE,
    is_public boolean NOT NULL DEFAULT false,
    body text NOT NULL
);
CREATE INDEX ON messages (owner);
CREATE TABLE plain (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, owner uuid, is_public boolean, body text NOT NULL);
SQL
  echo 'CREATE POLICY own ON messages USING (is_public OR owner = (SELECT auth.uid()));' >policies/messages.sql
  stacship deploy >/dev/null
  stacship keys create server --secret --scopes data:read,data:write,auth:users --env-file .env >/dev/null
done
if [ "${1:-}" = sdk ]; then
  stacship keys create app --public --env-file .env >/dev/null
  # Bun has at most 256 connections at once otherwise.
  BUN_CONFIG_MAX_HTTP_REQUESTS=1000 SERVER="$root/target/release/app" SERVER_PID=$web bun --env-file=.env "$root/sdk/typescript/test/measure.ts"
  exit
fi
cd "$work"
# With THROUGH, everyone comes in at another port, where Caddy stands in front.
python3 - "${THROUGH:-$port}" "$work" "$web" "$DATABASE_URL" <<'PY'
import concurrent.futures, http.client, json, os, secrets, selectors, socket, statistics, subprocess, sys, threading, time
port, work, web, database = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
password = secrets.token_hex(12)
def key(number):
    return next(line.split('=', 1)[1].strip() for line in open(f'{work}/{number}/.env') if line.startswith('STACSHIP_SECRET_KEY='))
keys = {number: key(number) for number in range(1, 6)}
def memory(): return int(subprocess.run(['ps', '-o', 'rss=', '-p', web], capture_output=True, text=True).stdout) / 1024
def kept():
    "What the system can't take back, which only macOS tells. It keeps the rest until something needs it."
    if sys.platform != 'darwin': return ''
    text = subprocess.run(['footprint', '-p', web], capture_output=True, text=True).stdout
    return ' (' + ' '.join(next(line for line in text.splitlines() if 'phys_footprint:' in line).split()[1:3]) + ')'
def cpu():
    text = subprocess.run(['ps', '-o', 'time=', '-p', web], capture_output=True, text=True).stdout.strip()
    if os.path.exists(f'/proc/{web}/stat'): # `ps` only knows whole seconds there
        return sum(map(int, open(f'/proc/{web}/stat').read().rsplit(')', 1)[1].split()[11:13])) / os.sysconf('SC_CLK_TCK')
    minutes, seconds = text.split(':')
    return int(minutes) * 60 + float(seconds)
def ask(connection, method, path, number, body=None, token=None):
    headers = {'apikey': keys[number], 'Content-Type': 'application/json'} | ({'Authorization': f'Bearer {token}'} if token else {})
    connection.request(method, '/api/v1' + path, json.dumps(body) if body is not None else None, headers)
    answer = connection.getresponse(); text = answer.read()
    assert answer.status < 300, (path, answer.status, text)
    return json.loads(text)
def new(): return http.client.HTTPConnection('localhost', port, timeout=30)
def person(place):
    number, who = place
    connection, email = new(), f'user{who}@example.test'
    user = ask(connection, 'POST', '/auth/users', number, {'email': email, 'password': password})
    return number, user['id'], ask(connection, 'POST', '/auth/sign-in', number, {'email': email, 'password': password})['access_token']

class Crowd(threading.Thread):
    """Many connections in one thread. Notes when each new message arrives."""
    def __init__(self, people):
        super().__init__(daemon=True)
        self.selector, self.arrived, self.ready, self.ended, self.others, self.is_over = selectors.DefaultSelector(), [], 0, 0, 0, False
        for number, user, token in people:
            connection = socket.create_connection(('localhost', port))
            body = json.dumps({'rows': {'all': 'messages?order=id.desc&limit=50'}})
            connection.sendall((f'POST /api/v1/live HTTP/1.1\r\nHost: localhost\r\napikey: {keys[number]}\r\nAuthorization: Bearer {token}\r\n'
                f'Content-Type: application/json\r\nContent-Length: {len(body)}\r\n\r\n{body}').encode())
            connection.setblocking(False)
            self.selector.register(connection, selectors.EVENT_READ, [b'', user])
    def run(self):
        while not self.is_over:
            for event, _ in self.selector.select(0.2):
                data, state = event.fileobj.recv(1 << 16), event.data
                if not data: self.ended += 1; self.selector.unregister(event.fileobj); continue
                now = time.time()
                *lines, state[0] = (state[0] + data).split(b'\n')
                for line in lines:
                    if line.startswith(b'HTTP/') and b' 200 ' not in line: raise SystemExit(line)
                    if line.startswith(b'data: {"query":"all","key"') and b'"rows":[' in line: self.ready += 1
                    elif line.startswith(b'data: {"query":"all","row"'):
                        row = json.loads(line[6:])['row']
                        if not row['is_public'] and row['owner'] != state[1]: self.others += 1
                        if row['body'].startswith('at '): self.arrived.append((row['id'], now - float(row['body'][3:])))
    def close(self):
        self.is_over = True; self.join()
        for each in list(self.selector.get_map().values()): each.fileobj.close()
def wait(crowd, count):
    for _ in range(300):
        if crowd.ready >= count: return
        time.sleep(0.1)
    raise SystemExit(f'only {crowd.ready} of {count} could join')
def percent(values, part): return sorted(values)[min(len(values) - 1, int(len(values) * part))] * 1000
def requests(seconds):
    connection, times, until = new(), [], time.time() + seconds
    while time.time() < until:
        began = time.perf_counter(); ask(connection, 'GET', '/data/plain?limit=1', 1); times.append(time.perf_counter() - began); time.sleep(0.01)
    return f'half within {percent(times, .5):.1f} ms, 99% within {percent(times, .99):.1f} ms'
def talk(numbers, owners, count, pace):
    connection = new()
    for turn in range(count):
        number = numbers[turn % len(numbers)]
        # Half of them are for everyone, and half for one person...
        ask(connection, 'POST', '/data/messages', number, {'owner': owners[number][turn % len(owners[number])], 'is_public': turn % 2 == 0, 'body': f'at {time.time()}'})
        time.sleep(pace)
def busy(numbers, people, count, pace):
    owners = {number: [user for at, user, _ in people if at == number] for number in numbers}
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        talking = pool.submit(talk, numbers, owners, count, pace)
        others = requests(count * pace); talking.result()
    time.sleep(1.5)
    return others
def report(crowd, expected):
    times = [took for _, took in crowd.arrived]
    assert len(times) == expected and crowd.others == 0 and crowd.ended == 0, (len(times), expected, crowd.others, crowd.ended)
    print(f'  {len(times)} arrivals: half within {percent(times, .5):.0f} ms, 95% within {percent(times, .95):.0f} ms, all within {max(times) * 1000:.0f} ms')

idle = memory()
with concurrent.futures.ThreadPoolExecutor(4) as pool:
    people = list(pool.map(person, [(number, who) for number in range(1, 6) for who in range(40)]))
warm = memory()
print(f'web server: {idle:.0f} MB idle, {warm:.0f} MB after 200 people signed in')
print('other requests while nobody watches:', requests(3))

# Everyone in one project: 40 people with 5 devices each, as many as a project may have.
one = [person for person in people if person[0] == 1] * 5
began = time.time(); crowd = Crowd(one); crowd.start(); wait(crowd, 200)
print(f'200 connections to one project joined in {time.time() - began:.2f} s, {memory():.0f} MB{kept()}')
others = busy([1], one, 60, 0.15)
print('200 watch one table, 6 new rows a second:'); report(crowd, 30 * 200 + 30 * 5)
print('  other requests meanwhile:', others)
crowd.close()

# As many as five projects may have.
began = time.time(); crowd = Crowd(people * 5); crowd.start(); wait(crowd, 1000)
print(f'1,000 connections to five projects joined in {time.time() - began:.2f} s, {memory():.0f} MB{kept()}')
used = cpu(); time.sleep(4); used = cpu() - used
print(f'  while nothing changes: {used / 4 * 100:.1f}% of a processor')
others = busy([1, 2, 3, 4, 5], people, 60, 0.15)
report(crowd, 30 * 200 + 30 * 5)
print('  other requests meanwhile:', others, f'and {memory():.0f} MB')
crowd.close(); time.sleep(1)
sizes = [f'{memory():.0f} MB{kept()}']
for _ in range(3):
    crowd = Crowd(people * 5); crowd.start(); wait(crowd, 1000); crowd.close(); time.sleep(0.5)
    sizes.append(f'{memory():.0f} MB{kept()}')
print(f'after everyone left: {sizes[0]}, and after 1,000 more came and left, three times: {", ".join(sizes[1:])}')

# In turns, so that whatever else the computer does hits both.
connection, owner = new(), people[0][1]
times = {'plain': [], 'messages': []}
for _ in range(40):
    for table, all in times.items():
        for turn in range(51):
            began = time.perf_counter()
            ask(connection, 'POST', f'/data/{table}', 1, {'owner': owner, 'is_public': False, 'body': 'x'})
            if turn: all.append((time.perf_counter() - began) * 1000)
print('one new row: ' + ', '.join(f'{statistics.median(all):.2f} ms in a table that is {"live" if table == "messages" else "not live"}' for table, all in times.items()))
PY
