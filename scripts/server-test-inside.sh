#!/usr/bin/env bash
# The parts of scripts/server-test.sh that run on the Linux machine, as root.
set -Eeuo pipefail
trap 'echo "FAILED: line $LINENO of server-test-inside.sh: $BASH_COMMAND" >&2' ERR
cd /opt/server-test
domain=stacship.test
address=https://$domain
work=/var/lib/server-test
settings=/etc/stacship/stacship.env
fail() { echo "FAILED: $1" >&2; tail -30 "$work/out" 2>/dev/null >&2 || true; exit 1; }
sql() { runuser -u postgres -- psql -X -Atq "${2:-stacship}" -c "$1"; }
setting() { sed -n "s/^$1=//p" $settings; }
# Without what earlier tests left there.
log() { journalctl --since "$(cat $work/began)" "$@"; }
postmaster() { head -1 /var/lib/postgresql/18/main/postmaster.pid; }
# Caddy signs the certificate itself here, so the command has to be told whom to trust.
authority=$work/authority.pem
stacship() { STACSHIP_HOME=$work/home STACSHIP_URL=$address STACSHIP_CA_FILE=$authority ./stacship "$@"; }

clean_up() {
  pkill -f server-test-load.py || true
  systemctl disable --now --quiet stacship-check.timer stacship-web@8000 stacship-web@8001 stacship-jobs stacship-agents stacship-scheduler stacship-firewall stacship-backup-full.timer stacship-backup-diff.timer caddy 2>/dev/null || true
  systemctl stop postgresql@18-main 2>/dev/null || true
  ip netns del outside 2>/dev/null || true
  rm -rf /etc/systemd/system/stacship-* /etc/systemd/system/postgresql@18-main.service.d /etc/systemd/system/caddy.service \
    /etc/systemd/journald.conf.d/stacship.conf /etc/postgresql/18/main/conf.d/stacship.conf /etc/caddy /var/lib/caddy \
    /etc/stacship /opt/stacship /var/lib/stacship /var/lib/stacship-backup /usr/local/bin/stacship-server /usr/local/lib/stacship-good \
    /usr/local/share/ca-certificates/Caddy_Local* /var/lib/server-test
  update-ca-certificates --fresh >/dev/null 2>&1 || true
  sed -i "/ $domain$/d" /etc/hosts
  systemctl daemon-reload
  rm -rf /etc/pgbackrest.conf /var/spool/pgbackrest /etc/postgresql/18/main/conf.d
  ! pg_lsclusters -h 2>/dev/null | grep -q '^18 main' || pg_dropcluster --stop 18 main 2>/dev/null || true
  rm -rf /etc/postgresql/18/main /var/lib/postgresql/18/main
}

# What Caddy's own package brings.
install_caddy() {
  getent passwd caddy >/dev/null || useradd --system --home-dir /var/lib/caddy --create-home --shell /usr/sbin/nologin caddy
  install -d -o caddy -g caddy /var/lib/caddy
  setcap cap_net_bind_service=+ep "$(readlink -f "$(command -v caddy)")" 2>/dev/null || true
  cat >/etc/systemd/system/caddy.service <<'UNIT'
[Unit]
Description=Caddy
After=network.target network-online.target
Requires=network-online.target
[Service]
Type=notify
User=caddy
Group=caddy
ExecStart=/usr/local/bin/caddy run --environ --config /etc/caddy/Caddyfile
ExecReload=/usr/local/bin/caddy reload --config /etc/caddy/Caddyfile --force
TimeoutStopSec=5s
LimitNOFILE=1048576
PrivateTmp=true
ProtectSystem=full
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE
[Install]
WantedBy=multi-user.target
UNIT
  systemctl daemon-reload
}

prepare() {
  clean_up
  mkdir -p $work /etc/caddy
  date '+%F %T' >$work/began
  install_caddy
  # Nobody gives a certificate to a name that only exists here.
  printf 'local_certs\nskip_install_trust\n' >/etc/caddy/stacship-global-test.caddy
  echo "127.0.0.1 $domain" >>/etc/hosts
  deploy/setup.sh >$work/out 2>&1 && fail "it doesn't ask for a domain"
  deploy/setup.sh $domain operator@example.com >$work/out 2>&1 || fail "setup.sh"
  local before keys
  before=$(postmaster) keys=$(md5sum $settings)
  deploy/setup.sh >$work/out 2>&1 || fail "setup.sh, the second time"
  [ "$(postmaster)" = "$before" ] || fail "the second time, it restarted Postgres"
  [ "$(md5sum $settings)" = "$keys" ] || fail "the second time, it changed the settings"
  [ "$(stat -c '%a %U:%G' $settings)" = "640 root:stacship" ] || fail "others can read the settings"
  caddy trust --address localhost:2019 >/dev/null 2>&1 || fail "trusting the test's certificates"
  cp /var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt $authority
  sed -i 's/^SIGN_UPS_A_DAY=.*/SIGN_UPS_A_DAY=5/' $settings
  echo "prepared twice, and nothing was restarted the second time"
}

page() {
  local token
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' $work/jar 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -w '%{http_code}' -b $work/jar -c $work/jar -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}

first_version() {
  [ "$(curl -s -o /dev/null -w '%{http_code}' $address/up)" = 200 ] || fail "$address doesn't answer"
  [ "$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' http://$domain/login)" = "308 $address/login" ] || fail "HTTP doesn't lead to HTTPS"
  cp "$(readlink -f /opt/stacship/current/app)" /usr/local/lib/stacship-good
  local code
  # Without being told, it trusts nobody it doesn't know.
  (STACSHIP_HOME=$work/nobody STACSHIP_URL=$address ./stacship login 2>&1 || true) | grep -q STACSHIP_CA_FILE || fail "the command trusts any certificate"
  # It fails until someone has approved it.
  code=$( (stacship login || true) | sed -n 's/.*code=//p' | head -1)
  touch $work/jar
  page $address/register >/dev/null
  page $address/register -d '{"name":"Test","email":"test@example.test","password":"'"$(openssl rand -hex 12)"'"}' >/dev/null
  sql "UPDATE users SET email_verified_at = now()"
  page $address/cli -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
  stacship login >/dev/null || fail "logging in"
  . /opt/server-test/scripts/edition.sh
  make_room "$(sql "SELECT slug FROM teams LIMIT 1")" env >/dev/null 2>&1 || fail "stacship-server"
  mkdir $work/shop
  (
    cd $work/shop
    export STACSHIP_HOME=$work/home STACSHIP_URL=$address STACSHIP_CA_FILE=$authority
    /opt/server-test/stacship init --name shop
    printf '\n[live]\ntables = ["notes"]\n' >>stacship.toml
    echo 'CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text NOT NULL);' >migrations/1.sql
    echo 'CREATE POLICY every ON notes USING (true);' >policies/notes.sql
    /opt/server-test/stacship deploy
    /opt/server-test/stacship keys create server --secret --scopes data:read,data:write --env-file .env
  ) >$work/out 2>&1 || fail "a project"
  readlink /opt/stacship/current >$work/version
}

start_load() {
  cat >$work/server-test-load.py <<'PY'
# People who watch and connect again, as the SDKs do, while rows are written one after the other. Neither tries anything twice.
import http.client, json, ssl, sys, threading, time
host, key, work = 'stacship.test', sys.argv[1], sys.argv[2]
context = ssl.create_default_context()
headers = {'apikey': key, 'Content-Type': 'application/json'}
written, failed, slowest, over = [], [], [0.0], threading.Event()
done = threading.Event()
seen, connected = [set() for _ in range(200)], [0] * 200
def new(): return http.client.HTTPSConnection(host, timeout=60, context=context)
def write(who):
    connection, n = new(), 0
    while not over.is_set():
        n += 1; body = f'{who}-{n}'; begin = time.time()
        try:
            connection.request('POST', '/api/v1/data/notes', json.dumps({'body': body}), headers)
            answer = connection.getresponse(); text = answer.read()
            if answer.status == 201: written.append(body)
            else: failed.append((answer.status, text[:200].decode()))
        except Exception as error:
            failed.append(repr(error)); connection = new()
        slowest[0] = max(slowest[0], time.time() - begin)
        time.sleep(0.1)
def watch(who):
    while not done.is_set():
        try:
            connection = new()
            connection.request('POST', '/api/v1/live', json.dumps({'rows': {'all': 'notes?order=id.desc&limit=200'}}), headers)
            answer = connection.getresponse()
            if answer.status != 200: failed.append(('live', answer.status, answer.read(200).decode())); time.sleep(1); continue
            connected[who] += 1
            for line in answer:
                if line.startswith(b'data: '):
                    data = json.loads(line[6:])
                    for row in data.get('rows') or [data.get('row')]:
                        if row: seen[who].add(row['body'])
                if done.is_set(): return
        except (OSError, http.client.HTTPException): pass
        time.sleep(0.5)
threading.stack_size(256 * 1024)
watchers = [threading.Thread(target=watch, args=(n,), daemon=True) for n in range(200)]
writers = [threading.Thread(target=write, args=(n,), daemon=True) for n in range(3)]
for thread in watchers: thread.start(); time.sleep(0.01)
while sum(1 for times in connected if times) < 200: time.sleep(0.1)
for thread in writers: thread.start()
open(f'{work}/ready', 'w')
while not __import__('os').path.exists(f'{work}/stop'): time.sleep(0.1)
over.set()
for thread in writers: thread.join()
end = time.time() + 10
while time.time() < end and any(len(rows & set(written)) < len(written) for rows in seen): time.sleep(0.1)
done.set()
missing = [len(written) - len(rows & set(written)) for rows in seen]
json.dump({'written': len(written), 'failed': failed[:5], 'failures': len(failed), 'slowest': round(slowest[0], 1),
    'connected': max(connected), 'missing': max(missing), 'missing_rows': sorted(set(written) - set.intersection(*seen))[:10]}, open(f'{work}/load', 'w'))
PY
  key=$(sed -n 's/^STACSHIP_SECRET_KEY=//p' $work/shop/.env)
  setsid nohup python3 $work/server-test-load.py "$key" $work >$work/load.log 2>&1 &
  local tries=300
  until [ -f $work/ready ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat $work/load.log >&2; fail "200 people can't watch"; }; sleep 0.1; done
}

same_or_new() {
  local before now
  before=$(cat $work/version) now=$(readlink /opt/stacship/current)
  case $1 in same) [ "$before" = "$now" ] ;; new) [ "$before" != "$now" ] ;; esac || fail "expected the $1 version, was $before, is $now"
  echo "$now" >$work/version
}

stop_load() {
  touch $work/stop
  local tries=200
  until [ -s $work/load ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || { cat $work/load.log >&2; fail "the load doesn't end"; }; sleep 0.1; done
  echo "load: $(cat $work/load)"
  [ "$(python3 -c "import json; load = json.load(open('$work/load')); print(load['failures'], load['missing'])")" = "0 0" ] || fail "requests or rows were lost"
  [ "$(python3 -c "import json; print(json.load(open('$work/load'))['written'])")" = "$(sql "SELECT count(*) FROM notes" "$(sed -n 's/^project = "\(.*\)"/\1/p' $work/shop/stacship.toml)")" ] ||
    fail "a row was written twice or never"
}

others() {
  local pid text token
  # Only what may be reached can be reached from outside.
  ip netns add outside
  ip link add there type veth peer name here netns outside
  ip addr add 10.99.0.1/24 dev there; ip link set there up
  ip -n outside addr add 10.99.0.2/24 dev here; ip -n outside link set here up
  setsid python3 -m http.server 9999 --bind 0.0.0.0 --directory /var/empty >/dev/null 2>&1 & pid=$!
  sleep 1
  reach() { ip netns exec outside timeout 1 bash -c "</dev/tcp/10.99.0.1/$1" 2>/dev/null && printf '%s ' "$1" || true; }
  text="$(reach 22)$(reach 80)$(reach 443)$(reach 5432)$(reach 8000)$(reach 8001)$(reach 2019)$(reach 9999)"
  [ "$text" = "22 80 443 " ] || fail "from outside one reaches: $text"
  systemctl stop stacship-firewall
  [ "$(reach 9999)" = "9999 " ] || fail "without the firewall, the test itself doesn't work"
  systemctl start stacship-firewall
  kill $pid
  ip netns del outside
  echo "from outside, only SSH, HTTP and HTTPS can be reached"

  # The web server ends without warning. Whoever asks meanwhile waits until it's back.
  systemctl kill --signal=KILL 'stacship-web@*'
  [ "$(curl -s -o /dev/null -w '%{http_code}' $address/login)" = 200 ] || fail "a request during a crash isn't answered"
  ! log -u caddy -o cat --no-pager | grep -q '"remote_ip"\|"headers"' || fail "Caddy's log says who asked"
  echo "a request during a crash of the web server is answered once it's back"

  # A query that wants all memory fails alone.
  pid=$(postmaster)
  sql "SET work_mem = '3GB'; SELECT count(*) FROM (SELECT DISTINCT repeat(md5(n::text), 20) FROM generate_series(1, 5000000) n) d" >$work/out 2>&1 && fail "a query got all the memory it wanted"
  grep -q "out of memory" $work/out || fail "the query didn't end for want of memory"
  [ "$(postmaster)" = "$pid" ] && [ "$(sql "SELECT 1")" = 1 ] || fail "Postgres was restarted"
  [ "$(sql "SELECT string_agg(setting, ' ' ORDER BY name) FROM pg_settings WHERE name IN ('max_locks_per_transaction', 'max_notify_queue_pages', 'max_parallel_workers_per_gather')")" = "1024 16384 0" ] || fail "the settings of Postgres"
  echo "a query that wants 3 GB of memory fails alone"

  text=$(stacship-server server:check --only-show 2>&1)
  echo "$text" | grep -q "This server has no backup" && echo "$text" | grep -q "no storage" || { echo "$text" >&2; fail "server:check"; }
  echo "$text" | grep -E "isn't running|can't be reached|doesn't answer" && fail "server:check sees problems that aren't there"
  token=$(setting METRICS_TOKEN)
  text=$(curl -s -H "Authorization: Bearer $token" $address/metrics)
  [ "$(echo "$text" | grep -c '^stacship_process_up{.*} 1$')" = 4 ] || { echo "$text" >&2; fail "the metrics"; }
  [ "$(curl -s -o /dev/null -w '%{http_code}' $address/metrics)" = 401 ] || fail "anyone can read the metrics"
  systemctl start stacship-check.service || fail "the check that runs every minute"

  # Some of them run once a day, so looking at the log isn't enough.
  text=$(stacship-server schedule:list 2>&1 | grep -F ' * ' | grep -v 'app::')
  [ -n "$text" ] && ! echo "$text" | grep -v -- ' --quiet ' || fail "a scheduled command writes text into the log"
  log -u 'stacship-web@*' -u stacship-jobs -u stacship-agents -u stacship-scheduler -o cat --no-pager >$work/log
  python3 - $work/log <<'PY' || fail "the log isn't JSON"
import json, sys
# Without what systemd says, and what each process says once when it starts.
lines = [line for line in open(sys.argv[1]) if line.strip() and not line.startswith(('Start', 'Stop', 'stacship-', 'Failed to', 'Server running at', 'Processing jobs from', 'Running scheduled tasks'))]
bad = []
for line in lines:
    try: assert 'message' in json.loads(line)
    except Exception: bad.append(line)
print(f'lines in the log: {len(lines)}')
print(''.join(sorted(set(bad))[:12]), end='', file=sys.stderr)
sys.exit(bool(bad))
PY
  for name in APP_KEY METRICS_TOKEN DATABASE_URL; do
    ! log --no-pager -o cat | grep -qF "$(setting $name | sed 's|.*:\(.*\)@.*|\1|')" || fail "$name is in the log"
  done
  ! log --no-pager -o cat | grep -qF "$(sed -n 's/^STACSHIP_SECRET_KEY=//p' $work/shop/.env)" || fail "a project's key is in the log"
  for name in web jobs agents scheduler; do
    pid=$(systemctl show -p MainPID --value "$([ $name = web ] && systemctl list-units --plain --no-legend 'stacship-web@*' | cut -d' ' -f1 || echo stacship-$name)")
    printf '%s %s MB, ' $name "$(awk '/^Pss:/ { print int($2 / 1024) }' "/proc/$pid/smaps_rollup")"
  done
  echo "in memory"
}

after_restart() {
  local tries=300
  until [ "$(curl -s -o /dev/null -w '%{http_code}' $address/login)" = 200 ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "nothing answers after a restart"; sleep 0.2; done
  systemctl is-active --quiet "stacship-web@$([ -e /etc/caddy/stacship/second ] && echo 8001 || echo 8000)" stacship-jobs stacship-agents stacship-scheduler stacship-firewall stacship-check.timer caddy || fail "something doesn't start by itself"
  nft list table inet stacship >/dev/null || fail "the firewall is gone after a restart"
  tries=700
  until [ "$(stat -c %Y /var/lib/stacship/server/scheduler)" -gt "$(date -d "$(uptime -s)" +%s)" ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the scheduler doesn't run every minute"; sleep 0.1; done
  echo "after a restart of the machine, everything runs again, $(awk '{ print int($1) }' /proc/uptime) seconds after it started"
}

mkdir -p $work
"$@"
