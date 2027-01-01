#!/usr/bin/env bash
# Lose a whole server without warning, and bring everything back on an empty one from its backup and two files of settings,
# against the clock, with the steps of docs/23-running-a-server.md. Then compare what an app on it sees: rows, accounts, files,
# secrets, agents, a run that was asleep, and the copies of projects.
#
# Runs on this Mac. The Linux machine `stacship` of Lima is the old server, and its Postgres is emptied. The new one,
# `stacship-new`, is made from the same Ubuntu image and installs its programs from the internet (about 100 MB). It's deleted
# afterwards, unless `--keep` is given: then its address, keys and project stay in the folder this prints.
#
# Needs scripts/dev-storage.sh start, the command (cargo build -p stacship-cli), and both programs for Linux:
#   cargo zigbuild --release -p app -p stacship-cli --bins --target aarch64-unknown-linux-gnu.2.36
# Takes about 6 minutes, because the old server first has to have something to lose.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD old=stacship new=stacship-new keep=
. scripts/edition.sh
[ "${1:-}" != --keep ] || keep=yes
export PROGRAMS=${PROGRAMS:-$root/target/$(uname -m | sed 's/arm64/aarch64/')-unknown-linux-gnu/release}
[ -x "$PROGRAMS/app" ] || { echo "Build the programs for Linux first. See the top of this script." >&2; exit 1; }
[ -d app/public/build ] || { echo "Build the pages first: cd app && bun --bun run build" >&2; exit 1; }
scripts/dev-storage.sh status >/dev/null || { echo "Run scripts/dev-storage.sh start first." >&2; exit 1; }
! limactl list -q | grep -qx $new || { echo "There is a machine $new already. Look at it, then remove it: limactl delete -f $new" >&2; exit 1; }
# Lima makes the same port of this Mac lead to the machine.
domain=stacship.localhost:8443 address=https://stacship.localhost:8443
work=$(mktemp -d /private/tmp/stacship-rebuild.XXXXXX)
prefix=rebuild-test-$(date +%s)
writer=
fail() { echo "FAILED: $1" >&2; tail -30 "$work/out" >&2 || true; exit 1; }
on() { local machine=$1; shift; limactl shell --workdir / "$machine" sudo "$@"; }
forget_backup() { # machine
  on "$1" sh -c 'systemctl stop postgresql@18-main; cd /; for what in stop "--force stanza-delete" start; do runuser -u postgres -- pgbackrest --stanza=main $what; done' >/dev/null 2>&1 || true
}
clean_up() {
  [ -z "$writer" ] || kill "$writer" 2>/dev/null || true
  if [ -n "$keep" ] && [ -f "$work/done" ]; then return; fi
  if [ "$(limactl list $new --format '{{.Status}}' 2>/dev/null)" = Running ]; then
    [ ! -f "$work/reference" ] || remove_project || echo "LEFT BEHIND: files under $prefix in the storage" >&2
    forget_backup $new
  fi
  limactl delete -f $new >/dev/null 2>&1 || true
  if [ "$(limactl list $old --format '{{.Status}}')" = Running ]; then
    forget_backup $old
    on $old bash /opt/server-test/scripts/server-test-inside.sh clean_up >/dev/null 2>&1 || true
    limactl stop $old >/dev/null 2>&1 || true
  fi
  rm -rf "${work:?}"
}
trap clean_up EXIT
trap 'exit 1' INT TERM
stacship() { STACSHIP_HOME=$work/home STACSHIP_URL=$address STACSHIP_CA_FILE=$work/authority.pem "$root/target/debug/stacship" "$@"; }
page() {
  local token
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o "$work/out" -w '%{http_code}' --cacert "$work/authority.pem" -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}
api() { # expected status, method, path, body, file with the key
  local got
  got=$(curl -s -o "$work/out" -w '%{http_code}' --cacert "$work/authority.pem" -X "$2" "$address/api/v1$3" -H 'Content-Type: application/json' -H "@$work/${5:-key}" ${4:+-d "$4"})
  [ "$got" = "$1" ] || fail "$2 $3 got $got instead of $1"
}
field() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$work/out" "$1"; }
# Files lie on this Mac, where only the machines know it by that name.
storage() { curl -s --connect-to "host.lima.internal:$port:127.0.0.1:$port" "$@"; }
event() { # expected status, id
  python3 - "$work/authority.pem" "$(cat "$work/hook")" "$1" "$2" "$work/shop/hook.env" >"$work/out" 2>&1 <<'PY' || fail "a webhook"
import hashlib, hmac, json, ssl, sys, urllib.error, urllib.request
authority, address, expected, name, file = sys.argv[1:]
secret = open(file).read().strip().split('=', 1)[1]
body = json.dumps({'id': name}).encode()
request = urllib.request.Request(address, body, {'x-signature': hmac.new(secret.encode(), body, hashlib.sha256).hexdigest(), 'Content-Type': 'application/json'})
try: answer = urllib.request.urlopen(request, context=ssl.create_default_context(cafile=authority))
except urllib.error.HTTPError as error: answer = error
print(answer.status, answer.read().decode())
sys.exit(str(answer.status) != expected)
PY
}
completed() { # a run
  local tries=300
  until api 200 GET "/runs/$1" && [ "$(field status)" = completed ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "a run doesn't finish"; sleep 0.2; done
}
remove_project() {
  local password path
  password=$(cat "$work/password")
  for path in "" /deletion; do
    page -X DELETE "$address/teams/$(cat "$work/team")/projects/$(cat "$work/reference")$path" -d "{\"current_password\":\"$password\"}" >/dev/null
  done
  local tries=100
  until [ "$(on $new runuser -u postgres -- psql -X -Atq -c "SELECT count(*) FROM pg_database WHERE datname = '$(cat "$work/reference")'" 2>/dev/null)" = 0 ]; do
    tries=$((tries - 1)); [ $tries -gt 0 ] || return 1; sleep 0.2
  done
}
send_deploy() { # machine
  COPYFILE_DISABLE=1 tar --no-xattrs -cf - deploy scripts/server-test-inside.sh |
    limactl shell --workdir / "$1" sh -c 'sudo rm -rf /opt/server-test && sudo install -d -o $(id -u) /opt/server-test && tar -xf - -C /opt/server-test 2>/dev/null'
  # Nobody gives a certificate to a name that only exists here. And pgBackRest only speaks HTTPS, but this storage doesn't.
  printf 'local_certs\nskip_install_trust\n' | on "$1" sh -c 'mkdir -p /etc/caddy/sites && cat >/etc/caddy/stacship-global-test.caddy'
  printf 'https://localhost:9443 {\n\treverse_proxy http://host.lima.internal:%s\n}\n' "$port" | on "$1" sh -c 'cat >/etc/caddy/sites/storage.caddy'
}
prepare() { # machine
  on "$1" /opt/server-test/deploy/setup.sh ${2:-} ${3:-} >"$work/out" 2>&1 || fail "setup.sh"
}
ship() { # machine
  SSH_CONFIG=$(limactl list "$1" --format '{{.SSHConfigFile}}') deploy/ship.sh "lima-$1" >"$work/out" 2>&1 || fail "ship.sh"
}
trust() { # machine
  on "$1" cat /var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt >"$work/authority.pem"
  # So that the server can look at itself from outside, as it does each minute.
  on "$1" caddy trust --address localhost:2019 >/dev/null 2>&1 || true
}
umask 077; touch "$work/jar" "$work/out"
eval "$(scripts/dev-storage.sh env)"
port=${AWS_ENDPOINT##*:}

# 1. A server with a backup.
[ "$(limactl list $old --format '{{.Status}}')" = Running ] || limactl start --tty=false $old >/dev/null 2>&1
send_deploy $old
on $old bash /opt/server-test/scripts/server-test-inside.sh clean_up >/dev/null 2>&1 || true
send_deploy $old
on $old bash /opt/server-test/scripts/server-test-inside.sh install_caddy
prepare $old stacship.localhost operator@example.com
# The keys go in through the input, so no list of processes shows them.
printf '%s\n' "APP_URL=$address" "AWS_ENDPOINT=http://host.lima.internal:$port" "AWS_ACCESS_KEY_ID=$AWS_ACCESS_KEY_ID" "AWS_SECRET_ACCESS_KEY=$AWS_SECRET_ACCESS_KEY" \
  "AWS_DEFAULT_REGION=$AWS_DEFAULT_REGION" "AWS_BUCKET=$AWS_BUCKET" AWS_USE_PATH_STYLE_ENDPOINT=true "AWS_PREFIX=$prefix" SIGN_UPS_A_DAY=50 |
  on $old python3 -c '
import sys
file = "/etc/stacship/stacship.env"
new = dict(line.strip().split("=", 1) for line in sys.stdin)
lines = [line for line in open(file).read().split("\n") if line.split("=")[0] not in new]
open(file, "w").write("\n".join(lines).rstrip("\n") + "\n" + "".join(f"{name}={value}\n" for name, value in new.items()))'
ship $old
printf '%s\n' BACKUP_S3_ENDPOINT=localhost BACKUP_S3_PORT=9443 BACKUP_S3_VERIFY=n BACKUP_S3_REGION=garage "BACKUP_S3_BUCKET=$AWS_BUCKET" \
  "BACKUP_S3_KEY=$AWS_ACCESS_KEY_ID" "BACKUP_S3_SECRET=$AWS_SECRET_ACCESS_KEY" "BACKUP_PASSWORD=$(openssl rand -base64 32)" "BACKUP_PATH=/$prefix-server" |
  on $old sh -c 'umask 077; cat >/etc/stacship/backup.env'
prepare $old
trust $old
# What a person keeps in their password manager.
on $old cat /etc/stacship/stacship.env >"$work/stacship.env"
on $old cat /etc/stacship/backup.env >"$work/backup.env"

# 2. An app on it.
code=$( (stacship login || true) | sed -n 's/.*code=//p' | head -1)
page "$address/register" >/dev/null
openssl rand -hex 12 >"$work/password"
page "$address/register" -d '{"name":"Test","email":"operator@example.com","password":"'"$(cat "$work/password")"'"}' >/dev/null
on $old runuser -u postgres -- psql -X -q stacship -c 'UPDATE users SET email_verified_at = now()'
page "$address/cli" -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
stacship login >"$work/out" 2>&1 || fail "logging in"
on $old runuser -u postgres -- psql -X -Atq stacship -c 'SELECT slug FROM teams' >"$work/team"
make_room "$(cat "$work/team")" on $old >/dev/null 2>&1 || fail "the plan"
mkdir "$work/shop"
(
  cd "$work/shop"
  stacship init --name shop
  cat >>stacship.toml <<'TOML'

[live]
tables = ["notes"]

[buckets.photos]
max_size = "1 MB"

[webhooks.till]
verify = "hmac"
secret = "TILL_WEBHOOK"
starts = "cashier"

[webhooks.till.hmac]
header = "x-signature"
id_field = "id"
TOML
  echo 'CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text NOT NULL);' >migrations/1.sql
  echo 'CREATE POLICY every ON notes USING (true);' >policies/notes.sql
  cat >agents/cashier.rs <<'RUST'
use stacship::prelude::*;

/// Counts the notes when the till calls.
#[stacship::agent]
async fn cashier(run: &Run, _event: Value) -> Result<u64> {
    run.step("count", run.db().table("notes").count()).await
}

/// Sleeps, and counts the notes after it.
#[stacship::agent]
async fn sleeper(run: &Run, seconds: u64) -> Result<u64> {
    run.sleep(Duration::from_secs(seconds)).await?;
    run.step("count", run.db().table("notes").count()).await
}
RUST
  echo 'mod cashier;' >>agents/lib.rs
  stacship deploy
  stacship keys create server --secret --scopes data:read,data:write,auth:users,storage:read,storage:write,agents:run,jobs:read,jobs:write --env-file .env
  echo "TILL_WEBHOOK=$(openssl rand -hex 16)" >hook.env
  stacship secrets set TILL_WEBHOOK --env-file hook.env --webhook
) >"$work/out" 2>&1 || fail "a project"
sed -n 's/^project = "\(.*\)"/\1/p' "$work/shop/stacship.toml" >"$work/reference"
printf 'apikey: %s\n' "$(sed -n 's/^STACSHIP_SECRET_KEY=//p' "$work/shop/.env")" >"$work/key"
api 200 GET /webhooks
python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["webhooks"][0]["url"])' "$work/out" >"$work/hook"
user='{"email":"ada@example.com","password":"'"$(cat "$work/password")"'"}'
api 201 POST /auth/users "$user"
api 200 POST /auth/sign-in "$user"; refresh=$(field refresh_token)
head -c 200000 /dev/urandom >"$work/photo"
api 201 POST /storage/photos '{"path":"a.bin","size":200000,"type":"application/octet-stream"}'
upload=$(field id)
[ "$(storage -o /dev/null -w '%{http_code}' -X PUT -H 'Content-Type: application/octet-stream' --data-binary "@$work/photo" "$(field url)")" = 200 ] || fail "uploading"
api 200 POST "/uploads/$upload"
event 200 before
on $old stacship-server backups:run >"$work/out" 2>&1 || fail "copying the project"
api 201 POST /agents/sleeper/runs '{"input":120}'; asleep=$(field id)
python3 - "$address" "$work" <<'PY' & writer=$!
# Writes rows one after the other, and notes each that the server confirmed, with the time.
import http.client, json, ssl, sys, time
host, work = sys.argv[1].removeprefix('https://'), sys.argv[2]
name, key = open(f'{work}/key').read().strip().split(': ')
connection = http.client.HTTPSConnection(host, timeout=5, context=ssl.create_default_context(cafile=f'{work}/authority.pem'))
with open(f'{work}/confirmed', 'w') as confirmed:
    n = 0
    while True:
        n += 1
        try:
            connection.request('POST', '/api/v1/data/notes', json.dumps({'body': f'note {n}'}), {name: key, 'Content-Type': 'application/json'})
            answer = connection.getresponse(); answer.read()
        except (OSError, http.client.HTTPException): break
        if answer.status == 201: print(time.time(), n, file=confirmed, flush=True)
        time.sleep(0.05)
PY
# The log is sent once a minute.
sleep 80

# 3. It's gone, without a goodbye.
kill -0 $writer || fail "the writer ended early"
limactl stop --force $old >/dev/null 2>&1
began=$(date +%s) last=$began
wait $writer 2>/dev/null || true; writer=
since() { local now; now=$(date +%s); echo "  $((now - last)) s  $1"; last=$now; }
echo "The old server is gone after $(wc -l <"$work/confirmed" | tr -d ' ') confirmed rows. From here on, the clock runs."
sed -n '/^cpus:/p; /^memory:/p; /^disk:/p; /^images:/,/digest/p' ~/.lima/$old/lima.yaml >"$work/lima.yaml"
printf 'vmType: vz\nmounts: []\ncontainerd: {system: false, user: false}\n' >>"$work/lima.yaml"
limactl start --tty=false --name=$new "$work/lima.yaml" >"$work/out" 2>&1 || fail "a new machine"
since "a new, empty machine"
send_deploy $new
on $new sh -c 'umask 077; mkdir -p /etc/stacship && cat >/etc/stacship/stacship.env' <"$work/stacship.env"
prepare $new
since "setup.sh installs and prepares everything"
on $new sh -c 'umask 077; cat >/etc/stacship/backup.env' <"$work/backup.env"
on $new /opt/server-test/deploy/backup/restore.sh --replace >"$work/out" 2>&1 || fail "restore.sh"
since "restore.sh brings all databases back"
prepare $new
since "setup.sh again"
ship $new
since "ship.sh sends StacShip"
trust $new
tries=100
until [ "$(curl -s -o /dev/null -w '%{http_code}' --cacert "$work/authority.pem" "$address/login")" = 200 ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "nothing answers"; sleep 0.2; done
api 200 GET '/data/notes?order=id.desc&limit=1'
echo "Everything is back after $(($(date +%s) - began)) seconds."

# 4. What an app sees.
on $new runuser -u postgres -- psql -X -Atq "$(cat "$work/reference")" -c "SELECT substr(body, 6) FROM notes" >"$work/found"
python3 - "$work" <<'PY' || fail "rows are missing"
import sys
work = sys.argv[1]
confirmed = {int(n): float(at) for at, n in (line.split() for line in open(f'{work}/confirmed'))}
found = [int(line) for line in open(f'{work}/found')]
assert len(found) == len(set(found)), 'a row is there twice'
lost = sorted(set(confirmed) - set(found))
print(f'rows: {len(found)} are back, and the last {len(lost)} are lost, from {max(confirmed.values()) - confirmed[lost[0]] if lost else 0:.0f} s before the end')
assert not lost or lost[0] > max(found), 'rows are missing in the middle'
assert not lost or max(confirmed.values()) - confirmed[lost[0]] < 65, 'more than a minute is lost'
PY
api 201 POST /data/notes '{"body":"note 1000000"}'
api 200 POST /auth/sign-in "$user"
api 200 POST /auth/refresh "{\"refresh_token\":\"$refresh\"}"
api 200 GET /storage/photos/a.bin
storage "$(field url)" | cmp -s - "$work/photo" || fail "the file has another content"
completed "$asleep"
[ "$(field output)" -gt 1 ] || fail "the run that was asleep"
event 200 after
job=$(python3 -c 'import json, sys; print(json.loads(open(sys.argv[1]).read().split(" ", 1)[1])["job"])' "$work/out")
tries=100
until api 200 GET "/jobs/$job" && [ "$(field status)" = succeeded ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the webhook's job"; sleep 0.2; done
completed "$(field run)"
(cd "$work/shop" && stacship activity) >"$work/out" 2>&1 || fail "the login of the command line, or the activity"
[ "$(page "$address/teams/$(cat "$work/team")/projects")" = 200 ] || fail "whoever was logged in to the dashboard isn't any more"
on $new stacship-server backups:test "$(cat "$work/reference")" >"$work/out" 2>&1 || fail "the copy of the project"
[ "$(on $new systemctl list-timers --all | grep -c stacship-backup)" = 2 ] || fail "the new server isn't saved"
on $new runuser -u postgres -- pgbackrest --stanza=main check >"$work/out" 2>&1 || fail "the new server doesn't go on with the backup"
echo "The same: accounts, sign-ins, a file, a secret, both agents, a run that slept through it, and the copy of the project."
echo "What the new server says about itself:"
on $new stacship-server server:check --only-show 2>&1 | sed 's/^/  /' || true
echo "PASSED"
touch "$work/done"
[ -z "$keep" ] || echo "$new runs on at $address. All about it is in $work. Its files are under $prefix in the storage."
