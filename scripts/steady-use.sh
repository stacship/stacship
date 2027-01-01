#!/usr/bin/env bash
# Use a server for a day as people do, and look whether it stays well: memory, disk, speed, and that nothing is lost, comes
# twice or reaches someone else. Eight projects, 40 people with 80 devices, about 16 requests a second, agents every minute, and
# every four hours an update.
#
#   scripts/rebuild-test.sh --keep                 makes the server, and prints its folder
#   scripts/steady-use.sh start <folder> [hours]   24 hours unless given. It runs on the Linux machine, not in this terminal
#   scripts/steady-use.sh report <folder>          at any time, also in between
#   scripts/steady-use.sh wait <folder>            until it's over, then the report
#   scripts/steady-use.sh stop <folder>            earlier than planned, then `wait`
#   scripts/steady-use.sh crowd <folder>           after `start` ended once: what 1,000 devices that watch cost, in a minute
#   scripts/steady-use.sh remove <folder>          deletes the Linux machine, its files and its backup
#
# Or on a real server that nobody uses yet, prepared with deploy/setup.sh and deploy/ship.sh:
#
#   SERVER=root@203.0.113.7 scripts/steady-use.sh start <new folder> [hours]
#
# Then the other commands need only the folder, this computer may sleep, and `remove` deletes the projects, the team and the
# account that the test made there, and nothing else.
#
# This Mac should stay awake and plugged in, with scripts/dev-storage.sh running. While it sleeps, the test does too: only the
# hours in which it's awake count.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD machine=stacship-new
. scripts/edition.sh
what=${1:-} work=${2:-} hours=${3:-24}
umask 077
if [ "$what" = start ] && [ -n "$work" ] && [ -n "${SERVER:-}" ] && [ ! -e "$work" ]; then
  mkdir -p "$work"
  echo "$SERVER" >"$work/server"
  ssh -o BatchMode=yes "$SERVER" "grep '^APP_URL=' /etc/stacship/stacship.env" >"$work/stacship.env" || { rm -r "$work"; echo "FAILED: $SERVER isn't a server with StacShip" >&2; exit 1; }
fi
[ -d "$work" ] && [ -f "$work/stacship.env" ] || { sed -n '2,25p' "$0" | cut -c3-; exit 1; }
work=$(cd "$work" && pwd)
address=$(sed -n 's/^APP_URL=//p' "$work/stacship.env")
server=$(cat "$work/server" 2>/dev/null || true)
fail() { echo "FAILED: $1" >&2; tail -30 "$work/out" >&2 || true; exit 1; }
on() {
  if [ -n "$server" ]; then
    ssh -o BatchMode=yes -o ConnectTimeout=20 "$server" "$(printf '%q ' "$@")"
  else
    limactl shell --workdir / $machine sudo "$@"
  fi
}
export STACSHIP_HOME=$work/home STACSHIP_URL=$address
# A real server has a certificate that everyone knows.
[ -n "$server" ] || export STACSHIP_CA_FILE=$work/authority.pem
stacship() { "$root/target/debug/stacship" "$@"; }
control() { on runuser -u postgres -- psql -X -Atq stacship -c "$1"; }
page() {
  local token
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o "$work/out" -w '%{http_code}' -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}
email=steady-use@example.test

# An account and a team for the test, on a server that isn't open to anyone yet.
make_account() {
  local code
  [ ! -f "$work/team" ] || return 0
  touch "$work/jar" "$work/out"
  openssl rand -hex 12 >"$work/password"
  let_in "$email" control
  code=$( (stacship login || true) | sed -n 's/.*code=//p' | head -1)
  page "$address/register" >/dev/null
  page "$address/register" -d '{"name":"Steady use","email":"'$email'","password":"'"$(cat "$work/password")"'"}' >/dev/null
  control "UPDATE users SET email_verified_at = now() WHERE email = '$email'"
  page "$address/cli" -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
  stacship login >"$work/out" 2>&1 || fail "logging in"
  control "SELECT t.slug FROM teams t JOIN memberships m ON m.team_id = t.id JOIN users u ON u.id = m.user_id WHERE u.email = '$email'" >"$work/team"
  [ "$(wc -l <"$work/team")" -eq 1 ] || { rm "$work/team"; fail "the team"; }
  make_room "$(cat "$work/team")" on >"$work/out" 2>&1 || fail "the plan"
}

# Delete something with the password. StacShip only takes a few passwords in a minute.
gone() { # address, password
  local tries=30
  while [ "$(page -X DELETE "$1" -d "{\"current_password\":\"$2\"}")" = 429 ]; do
    tries=$((tries - 1)); [ $tries -gt 0 ] || fail "$1 can't be deleted"; sleep 5
  done
}

# Everything that the test made on a real server.
remove_from_server() {
  local password folder reference path tries=150
  password=$(cat "$work/password")
  on sh -c 'systemctl stop steady-use 2>/dev/null; rm -rf /opt/steady-use' || true
  # The session may be over by now.
  page "$address/login" >/dev/null
  page "$address/login" -d '{"email":"'$email'","password":"'"$password"'"}' >/dev/null
  for folder in "$work"/steady/[0-9]*; do
    [ -f "$folder/stacship.toml" ] || continue
    reference=$(sed -n 's/^project *= *"\(.*\)"/\1/p' "$folder/stacship.toml")
    # One that an earlier try has removed answers 404.
    for path in "" /deletion; do
      gone "$address/teams/$(cat "$work/team")/projects/$reference$path" "$password"
    done
  done
  until [ "$(control "SELECT count(*) FROM projects p JOIN teams t ON t.id = p.team_id WHERE t.slug = '$(cat "$work/team")'")" = 0 ]; do
    tries=$((tries - 1)); [ $tries -gt 0 ] || fail "its projects are still there"; sleep 1
  done
  page -X DELETE "$address/teams/$(cat "$work/team")" >/dev/null
  gone "$address/account" "$password"
  [ "$(control "SELECT count(*) FROM users WHERE email = '$email'")" = 0 ] || fail "its account is still there"
  on sh -c 'sed -i "/^LIMIT_PROJECTS=50$/d" /etc/stacship/stacship.env; stacship-server restart' >"$work/out" 2>&1 || fail "the settings"
}

make_project() { # number
  local folder=$work/steady/$1
  mkdir -p "$folder"
  (
    cd "$folder"
    # Built once, and the same for all.
    [ "$1" = 1 ] || cp -cR "$work/steady/1/agents" . 2>/dev/null || cp -R "$work/steady/1/agents" .
    stacship init --name "steady$1"
    cat >>stacship.toml <<'TOML'

[live]
tables = ["notes"]

[buckets.photos]
max_size = "1 MB"

[changes.new-order]
table = "orders"
on = ["insert"]
starts = "confirm"

[schedules.tick]
cron = "* * * * *"
starts = "ticker"

[webhooks.till]
verify = "hmac"
secret = "TILL_WEBHOOK"
starts = "cashier"

[webhooks.till.hmac]
header = "x-signature"
id_field = "id"
TOML
    cat >migrations/1.sql <<'SQL'
CREATE TABLE notes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE,
    body text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON notes (owner, id);
CREATE TABLE orders (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, item text NOT NULL, confirmed int NOT NULL DEFAULT 0, created_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE ticks (minute timestamptz PRIMARY KEY, times int NOT NULL DEFAULT 1);
-- What the agents add. So a second time shows, and isn't just written over the first.
CREATE TABLE done (order_id bigint, minute timestamptz);
CREATE FUNCTION count_done() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.order_id IS NOT NULL THEN
        UPDATE orders SET confirmed = confirmed + 1 WHERE id = NEW.order_id;
    ELSE
        INSERT INTO ticks (minute) VALUES (NEW.minute) ON CONFLICT (minute) DO UPDATE SET times = ticks.times + 1;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER count_done BEFORE INSERT ON done FOR EACH ROW EXECUTE FUNCTION count_done();
SQL
    cat >policies/all.sql <<'SQL'
CREATE POLICY own_notes ON notes USING (owner = (SELECT auth.uid())) WITH CHECK (owner = (SELECT auth.uid()));
CREATE POLICY own_photos ON storage.files USING (bucket = 'photos' AND owner = (SELECT auth.uid())) WITH CHECK (bucket = 'photos' AND owner = (SELECT auth.uid()));
SQL
    if [ "$1" = 1 ]; then
      cat >agents/steady.rs <<'RUST'
use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Change {
    key: Key,
}

#[derive(Deserialize, JsonSchema)]
struct Key {
    id: i64,
}

#[derive(Deserialize, JsonSchema)]
struct Time {
    scheduled_at: String,
}

/// Confirms an order.
#[stacship::agent]
async fn confirm(run: &Run, change: Change) -> Result<()> {
    run.step("confirm", run.db().table("done").insert(json!({ "order_id": change.key.id }))).await.map(drop)
}

/// Notes that a minute has begun.
#[stacship::agent]
async fn ticker(run: &Run, time: Time) -> Result<()> {
    run.step("tick", run.db().table("done").insert(json!({ "minute": time.scheduled_at }))).await.map(drop)
}

/// Counts the orders when the till calls.
#[stacship::agent]
async fn cashier(run: &Run, _event: Value) -> Result<u64> {
    run.step("count", run.db().table("orders").count()).await
}

/// Sleeps, and counts the orders after it.
#[stacship::agent]
async fn sleeper(run: &Run, seconds: u64) -> Result<u64> {
    run.sleep(Duration::from_secs(seconds)).await?;
    run.step("count", run.db().table("orders").count()).await
}
RUST
      echo 'mod steady;' >>agents/lib.rs
    fi
    stacship deploy
    stacship keys create server --secret --scopes data:read,data:write,auth:users,storage:read,storage:write,agents:run,jobs:read,jobs:write --env-file .env
    echo "TILL_WEBHOOK=$(openssl rand -hex 16)" >hook.env
    stacship secrets set TILL_WEBHOOK --env-file hook.env --webhook
  ) >"$work/out" 2>&1 || fail "project $1"
}

start() {
  [ "$(on systemctl is-active steady-use 2>/dev/null)" != active ] || fail "it runs already"
  [ -z "$server" ] || make_account
  if [ ! -f "$work/steady/ready" ]; then
    # More projects than a team can have. All other limits are the plan's.
    on sh -c 'grep -q "^LIMIT_PROJECTS=" /etc/stacship/stacship.env || echo LIMIT_PROJECTS=50 >>/etc/stacship/stacship.env; stacship-server restart' >"$work/out" 2>&1 || fail "the settings"
    # Those of an earlier try that was interrupted stay.
    for number in 1 2 3 4 5 6 7 8; do [ -f "$work/steady/$number/hook.env" ] || make_project $number; done
    openssl rand -hex 12 >"$work/steady/password"
    touch "$work/steady/ready"
  fi
  python3 - "$work" "$address" <<'PY' >"$work/projects.json"
import glob, json, os, ssl, sys, urllib.error, urllib.request
work, address = sys.argv[1:]
context = ssl.create_default_context(cafile=f'{work}/authority.pem' if os.path.exists(f'{work}/authority.pem') else None)
password = open(f'{work}/steady/password').read().strip()
projects = []
for folder in sorted(glob.glob(f'{work}/steady/[0-9]*')):
    value = lambda file, name: next(line.split('=', 1)[1].strip().strip('"') for line in open(f'{folder}/{file}') if line.replace(' ', '').startswith(name + '='))
    key = value('.env', 'STACSHIP_SECRET_KEY')
    def ask(path, body=None):
        request = urllib.request.Request(f'{address}/api/v1{path}', json.dumps(body).encode() if body else None, {'apikey': key, 'Content-Type': 'application/json'})
        return json.load(urllib.request.urlopen(request, context=context))
    for number in range(5):
        try: ask('/auth/users', {'email': f'person{number}@example.test', 'password': password})
        except urllib.error.HTTPError as error:
            if error.code != 409: raise
    projects.append({'name': folder.rsplit('/', 1)[1], 'reference': value('stacship.toml', 'project').split('"')[-1], 'key': key, 'password': password,
        'till': value('hook.env', 'TILL_WEBHOOK'), 'hook': ask('/webhooks')['webhooks'][0]['url']})
print(json.dumps({'url': address, 'visitors': 2, 'pause': 1.0, 'compare': int(os.environ.get('COMPARE', 600)), 'update': int(os.environ.get('UPDATE', 14400)), 'projects': projects}))
PY
  on sh -c 'rm -rf /opt/steady-use && install -d -m 700 /opt/steady-use'
  tar --no-xattrs -cf - -C "$work" projects.json $([ -n "$server" ] || echo authority.pem) -C "$root/scripts" steady-use-inside.py | on tar -xf - --no-same-owner -C /opt/steady-use
  on sh -c 'date "+%F %T" >/opt/steady-use/began'
  on systemd-run --quiet --unit=steady-use --collect -p LimitNOFILE=65536 python3 /opt/steady-use/steady-use-inside.py /opt/steady-use "$hours"
  sleep 20
  [ "$(on systemctl is-active steady-use)" = active ] || { on journalctl -u steady-use -n 30 --no-pager -o cat >"$work/out"; fail "it ended at once"; }
  echo "It runs for $hours hours. See it with: scripts/steady-use.sh report $work"
}

report() {
  on sh -c 'cat /opt/steady-use/end.json 2>/dev/null || cat /opt/steady-use/state.json' >"$work/steady.json" || fail "there is nothing to report yet"
  # Without passwords and keys in it. These lines are ours: what went wrong on the server itself.
  on sh -c 'journalctl -u "stacship-*" -u caddy -u postgresql@18-main --since "$(cat /opt/steady-use/began)" -p err --no-pager -o cat | cut -c1-300 | sort | uniq -c | sort -rn | head -20
    echo "--"; stat -c "last copy of the server: %y" /var/lib/stacship-backup/last; runuser -u postgres -- psql -X -Atq stacship -c "SELECT count(*) || '"' copies of projects'"' FROM project_backups"
    stacship-server server:check --only-show 2>/dev/null' >"$work/server.txt"
  python3 - "$work/steady.json" "$work/server.txt" <<'PY'
import json, sys, time
state = json.load(open(sys.argv[1]))
samples, counts, sleeps = state['samples'], state['counts'], state.get('sleeps', [])
asleep = lambda until: sum(min(to, until) - since for since, to in sleeps if since < until)
hours = lambda at: (at - state['began'] - asleep(at)) / 3600
print(f"{hours(samples[-1]['at']):.1f} of {hours(state['end']):.1f} hours, since {time.strftime('%F %T', time.localtime(state['began']))}" + (f". The computer slept {len(sleeps)} times, {asleep(state['end']) / 3600:.1f} hours, which don't count" if sleeps else ''))
for at, took in state.get('restarts', []): print(f"The test itself was restarted at {time.strftime('%F %T', time.localtime(at))}, as by Ubuntu's updates, and could go on after {took} s")
print(', '.join(f'{value:,} {name}' for name, value in counts.items()))
parts = min(12, max(1, len(samples) // 3)); size = -(-len(samples) // parts)
print(f"\n{'hours':>9} {'req/s':>6} {'half':>7} {'99%':>7} {'slowest':>8} | {'web':>5} {'jobs':>5} {'agents':>6} {'sched':>5} {'caddy':>5} {'postgres':>8} {'free MB':>7} | {'control':>7} {'projects':>8} {'wal':>6} {'disk MB':>7} {'load':>5}")
for begin in range(0, len(samples), size):
    group = samples[begin:begin + size]
    middle = lambda take: sorted(map(take, group))[len(group) // 2]
    most = lambda name: max(sample['memory'][name] for sample in group)
    print(f"{hours(group[0]['at']) - 1 / 60:4.1f}-{hours(group[-1]['at']):4.1f} {sum(sample['requests'] for sample in group) / len(group) / 60:6.1f} {middle(lambda s: s['half']):4.1f} ms {middle(lambda s: s['most99']):4.0f} ms {max(sample['slowest'] for sample in group):5.0f} ms |"
        f" {most('web'):5.0f} {most('jobs'):5.0f} {most('agents'):6.0f} {most('scheduler'):5.0f} {most('caddy'):5.0f} {most('postgres'):8.0f} {min(sample['free'] for sample in group):7} | {group[-1]['control']:7} {group[-1]['projects']:8} {group[-1]['wal']:6} {group[-1]['disk']:7} {middle(lambda s: s['load']):5.2f}")
print('Memory is the most of each time, in MB.')
print(f"\n{counts.get('problems', 0)} problems")
def show(problems):
    seen = {}
    for at, what, detail in problems: seen.setdefault(what, []).append((at, detail))
    for what, list in seen.items(): print(f'  {len(list)} x {what}, first {list[0][0]}: {list[0][1]}')
show(state['problems'])
if state.get('after_sleep'): print('Failed in the 90 seconds after the computer woke up:'); show(state['after_sleep'])
print('\nThe server itself, errors in the log first:')
print(open(sys.argv[2]).read())
PY
}

case $what in
  start) start ;;
  report) report ;;
  wait)
    # Keeps this Mac awake for as long as this runs. A closed lid still lets it sleep.
    ! command -v caffeinate >/dev/null || caffeinate -i -w $$ &
    while [ "$(on systemctl is-active steady-use 2>/dev/null)" = active ]; do
      sleep 60
      [ -z "$server" ] || continue
      # Its backup and the machine's disk are both on this computer. Better an early end than a full disk.
      free=$(df -k "$root" | awk 'NR == 2 { print int($4 / 1048576) }')
      [ "$free" -ge 2 ] || { echo "Stopped early: only $free GB of this computer's disk are free."; on touch /opt/steady-use/stop; break; }
    done
    while [ "$(on systemctl is-active steady-use 2>/dev/null)" = active ]; do sleep 5; done
    report ;;
  crowd)
    [ "$(on systemctl is-active steady-use 2>/dev/null)" != active ] || fail "it still runs"
    on tee /opt/steady-use/steady-use-inside.py <"$root/scripts/steady-use-inside.py" >/dev/null
    on sh -c 'ulimit -n 65536; exec python3 /opt/steady-use/steady-use-inside.py /opt/steady-use crowd' ;;
  stop) on touch /opt/steady-use/stop ;;
  remove)
    if [ -n "$server" ]; then
      remove_from_server
      echo "Removed the test's projects, team and account from $server."
      rm -rf "${work:?}"
      exit
    fi
    on sh -c 'systemctl stop steady-use stacship-check.timer; systemctl stop "stacship-*"; systemctl stop postgresql@18-main; cd /; for what in stop "--force stanza-delete" start; do runuser -u postgres -- pgbackrest --stanza=main $what; done' >/dev/null 2>&1 || true
    limactl delete -f $machine >/dev/null 2>&1
    echo "Removed. Files of its projects may be left in the storage under $(sed -n 's/^AWS_PREFIX=//p' "$work/stacship.env")."
    rm -rf "${work:?}" ;;
  *) fail "what is '$what'?" ;;
esac
