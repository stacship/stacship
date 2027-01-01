#!/usr/bin/env bash
# The parts of scripts/install-test.sh that run on the Linux machine, as root. `.github/workflows/release.yml` runs some of them
# with a finished release, whose version is in FIRST_VERSION.
set -Eeuo pipefail
trap 'echo "FAILED: line $LINENO of install-test-inside.sh: $BASH_COMMAND" >&2; tail -30 $work/out >&2' ERR
work=/opt/install-test
cd $work
domain=stacship.test address=https://stacship.test first=${FIRST_VERSION:-0.1.0}
settings=/etc/stacship/stacship.env
fail() { echo "FAILED: $1" >&2; [ -z "${GITHUB_ACTIONS:-}" ] || echo "::error::$1"; tail -40 $work/out >&2 || true; exit 1; }
says() { grep -qF -- "$1" $work/out || fail "it doesn't say: $1, but: $(tail -n 1 $work/out | cut -c1-300)"; }
set_to() { sed -i "s|^$1=.*|$1=$2|" $settings; }
sql() { runuser -u postgres -- psql -X -Atq stacship -c "$1"; }
# The certificate is one that only this test trusts.
export STACSHIP_HOME=$work/home STACSHIP_URL=$address STACSHIP_CA_FILE=$work/authority.crt
stacship() { $work/stacship "$@"; }
version() { cat /opt/stacship/current/VERSION; }
# A browser: address, then more for curl. Prints the status.
page() { # file with the cookies, address
  local jar=$1 token
  shift
  touch "$work/$jar"
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/$jar" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o $work/page -w '%{http_code}' -b "$work/$jar" -c "$work/$jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}
expect() { # status, then as for `page`
  local wanted=$1 got
  shift
  got=$(page "$@")
  [ "$got" = "$wanted" ] || { head -c 600 $work/page >&2; fail "$2 answered $got instead of $wanted"; }
}

prepare() {
  # Only what the test needs, so that install.sh finds an empty Ubuntu.
  echo "127.0.0.1 $domain" >>/etc/hosts
  command -v curl >/dev/null || { echo "This Ubuntu has no curl, so it's installed first"; apt-get update -q >/dev/null; DEBIAN_FRONTEND=noninteractive apt-get install -yq curl >/dev/null 2>&1; }
  install -m 644 authority.crt /usr/local/share/ca-certificates/install-test.crt
  update-ca-certificates >/dev/null 2>&1
  install -d /etc/caddy /etc/caddy-test
  cp authority.* /etc/caddy-test/ && chmod 644 /etc/caddy-test/*
  cat >/etc/caddy/stacship-global-test.caddy <<'CADDY'
local_certs
skip_install_trust
pki {
	ca local {
		root {
			cert /etc/caddy-test/authority.crt
			key /etc/caddy-test/authority.key
		}
	}
}
CADDY
  . /etc/os-release
  echo "An empty $PRETTY_NAME on $(uname -m)"
}

run_installer() { curl -fsSL "$STACSHIP_RELEASES/latest/download/install.sh" | bash -s -- "$@" >$work/out 2>&1; }

installs() {
  # What it refuses, before it changes anything.
  run_installer && fail "it needs no domain"
  says "for which domain"
  run_installer nowhere.invalid ada@example.com && fail "it takes a domain that leads nowhere"
  says "leads nowhere yet"
  mkdir -p /etc/postgresql/16
  run_installer $domain ada@example.com && fail "it takes a server with another Postgres"
  says "already has Postgres"
  rm -r /etc/postgresql
  [ ! -e /opt/stacship ] && [ ! -e /etc/stacship ] || fail "it left something behind"

  local began=$SECONDS
  # As for a lost server. It also stands for an attempt that ended halfway.
  run_installer --prepare old.$domain ada@example.com --anyway || fail "preparing"
  [ ! -e /opt/stacship/current ] && ! systemctl is-active --quiet stacship-jobs || fail "something runs already"
  run_installer $domain ada@example.com || fail "installing"
  ! grep -q "old.$domain" $settings || fail "the domain of the first attempt is still there"
  echo "installed in $((SECONDS - began)) seconds, with all packages"
  says "StacShip $first runs at $address"
  says "This link makes the account of ada@example.com"
  sed -n 's|^ *\(https://.*/welcome/.*\)$|\1|p' $work/out >$work/link
  [ "$(version)" = "$first" ] || fail "the wrong version"
  # Everything else can go on without a person.
  run_installer $domain ada@example.com && fail "it installs twice"
  says "runs here already"
  /usr/local/bin/garage --version | grep -q v2.6.0 || fail "Garage"
  stacship-server server:check --only-show >$work/out 2>&1
  ! grep -q SERIOUS $work/out || fail "something is wrong with the new server"
}

accounts() {
  local link team
  link=$(cat $work/link)
  expect 200 ada "$link"
  expect 302 ada "$link" -d "{\"name\":\"Ada\",\"password\":\"$(openssl rand -hex 12)\"}"
  expect 200 ada -L $address/dashboard
  expect 302 nobody "$link"
  team=$(sql "SELECT slug FROM teams")
  # Nobody else gets in without a link.
  expect 200 eve $address/register
  page eve $address/register -d "{\"name\":\"Eve\",\"email\":\"eve@example.com\",\"password\":\"$(openssl rand -hex 12)\"}" >/dev/null
  [ "$(sql "SELECT count(*) FROM users")" = 1 ] || fail "a stranger got an account"

  expect 302 ada "$address/teams/$team/invitations" -d '{"email":"ben@example.com","role":"admin"}'
  expect 200 ada "$address/teams/$team/members"
  python3 - <<'PY' >$work/link
import html, re
page = html.unescape(open('/opt/install-test/page').read()).replace('\\/', '/')
print(re.search(r'https://[^"]*/join/[^"]*', page).group(0).replace('\\u0026', '&'))
PY
  link=$(cat $work/link)
  expect 200 ben "$link"
  expect 302 ben "$link" -d "{\"name\":\"Ben\",\"password\":\"$(openssl rand -hex 12)\"}"
  [ "$(sql "SELECT count(*) FROM memberships")" = 2 ] || fail "Ben isn't in the team"
  [ "$(sql "SELECT count(*) FROM teams")" = 1 ] || fail "Ben got a team of his own"
  echo "two accounts, without a single email"
}

use() {
  local code
  code=$( (stacship login || true) 2>/dev/null | sed -n 's/.*code=//p' | head -1)
  page ada $address/cli -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
  stacship login >$work/out 2>&1 || fail "logging in with the command"
  mkdir $work/shop
  (
    cd $work/shop
    $work/stacship init --name shop
    printf '\n[buckets.pictures]\n' >>stacship.toml
    echo 'CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text NOT NULL);' >migrations/1.sql
    echo 'CREATE POLICY every ON notes USING (true);' >policies/notes.sql
    $work/stacship deploy
    $work/stacship keys create server --secret --scopes data:read,data:write,storage:read,storage:write --env-file .env
  ) >$work/out 2>&1 || fail "a project"
  sed -n 's/^STACSHIP_SECRET_KEY=/apikey: /p' $work/shop/.env >$work/key
  [ -s $work/key ] || fail "the key"
  echo '{"body":"first"}' | curl -fsS -H @$work/key -H 'Content-Type: application/json' -d @- $address/api/v1/data/notes >$work/out 2>&1 || fail "a row"
  # A file goes to the storage on this server, and comes back.
  head -c 300000 /dev/urandom >$work/picture
  stacship_file || fail "a file"
  echo "a project with a table and a file"
}

stacship_file() {
  (
    cd $work/shop
    $work/stacship files upload $work/picture pictures/one.bin
    $work/stacship files download pictures/one.bin $work/again --replace
  ) >$work/out 2>&1 && cmp $work/picture $work/again
}

dashboard_access() {
  local outside
  # From here to this address, a visitor isn't the server itself.
  outside=$(hostname -I | tr ' ' '\n' | grep -m1 -E '^[0-9]+\.')
  from_outside() { curl -s -o $work/page -w '%{http_code}' --resolve "$domain:443:$outside" "$@"; }
  [ "$(from_outside $address/login)" = 200 ] || fail "everyone can open the dashboard at first"
  set_to DASHBOARD_ACCESS local
  stacship-server restart >$work/out 2>&1 || fail "restarting with another setting"
  [ "$(from_outside $address/login)" = 403 ] || fail "local"
  [ "$(from_outside -H 'X-Forwarded-For: 127.0.0.1' $address/login)" = 403 ] || fail "a visitor can pretend to be the server"
  [ "$(from_outside -H @$work/key $address/api/v1/data/notes)" = 200 ] || fail "apps have to go on"
  # What a tunnel of SSH leads to.
  [ "$(from_outside "http://$outside:8002/login")" = 000 ] || fail "the port for tunnels can be reached from outside"
  expect 200 tunnel http://localhost:8002/login
  stacship-server accounts:invite cleo@example.com >$work/out 2>&1
  says "ssh -N -L 8002:localhost:8002 root@$domain"
  local link
  link=$(sed -n 's|^ *\(http://localhost:8002/welcome/.*\)$|\1|p' $work/out)
  expect 200 cleo "$link"
  expect 302 cleo "$link" -d "{\"name\":\"Cleo\",\"password\":\"$(openssl rand -hex 12)\"}"
  curl -s -o /dev/null -D - http://localhost:8002/dashboard | grep -i '^location' >$work/out
  grep -q "http://localhost:8002/login" $work/out || fail "it sends people away from the tunnel"
  # A list with a space needs quotes.
  set_to DASHBOARD_ACCESS "203.0.113.7, $outside"
  stacship-server restart >$work/out 2>&1 && fail "it restarts with settings that can't be read"
  says "runs on with the old ones"
  says "DASHBOARD_ACCESS"
  [ "$(from_outside $address/login)" = 403 ] || fail "the old settings are gone"
  set_to DASHBOARD_ACCESS "203.0.113.7,$outside"
  stacship-server restart >$work/out 2>&1 || fail "restarting with a list"
  [ "$(from_outside $address/login)" = 200 ] || fail "an address on the list"
  set_to DASHBOARD_ACCESS off
  stacship-server restart >$work/out 2>&1 || fail "restarting without a dashboard"
  [ "$(from_outside $address/login)" = 403 ] && expect 403 nobody http://localhost:8002/login || fail "off"
  [ "$(from_outside -H @$work/key $address/api/v1/data/notes)" = 200 ] || fail "apps have to go on without a dashboard"
  set_to DASHBOARD_ACCESS evryone
  stacship-server restart >$work/out 2>&1 && fail "it restarts with a typing mistake"
  says "DASHBOARD_ACCESS has “evryone”"
  [ "$(from_outside $address/login)" = 403 ] || fail "a typing mistake opens the dashboard"
  set_to DASHBOARD_ACCESS everyone
  stacship-server restart >$work/out 2>&1
  [ "$(from_outside $address/login)" = 200 ] || fail "everyone again"
  echo "the dashboard opens only for whom the setting says"
}

update() { stacship-server update "$@" >$work/out 2>&1; }

nothing_new() {
  update || fail "looking for a new version"
  says "there is nothing newer"
}

refuses_what_was_changed() {
  local before
  before=$(readlink /opt/stacship/current; ls /opt/stacship/releases)
  update && fail "it takes a program that isn't what the release says"
  says "Nothing was changed"
  [ "$(readlink /opt/stacship/current; ls /opt/stacship/releases)" = "$before" ] || fail "it changed something"
}

updates() {
  local before failed
  before=$(md5sum $settings)
  update --check || fail "only looking"
  says "0.1.1 can be installed"
  [ "$(version)" = 0.1.0 ] || fail "it only had to look"
  # An app writes one row after the other, and tries nothing twice.
  (
    n=0 failed=0
    while [ ! -e $work/over ]; do
      n=$((n + 1))
      curl -fsS -m 60 -o /dev/null -H @$work/key -H 'Content-Type: application/json' -d "{\"body\":\"row $n\"}" $address/api/v1/data/notes 2>>$work/lost || failed=$((failed + 1))
      sleep 0.05
    done
    echo "$n $failed" >$work/written
  ) &
  local began=$SECONDS
  update || fail "updating"
  echo "updated in $((SECONDS - began)) seconds"
  [ "$(version)" = 0.1.1 ] || fail "the wrong version"
  [ "$(md5sum $settings)" = "$before" ] || fail "it changed the settings"
  cmp $settings "$(ls -d /var/lib/stacship-backup/settings/20*)/stacship.env" || fail "it saved no copy of the settings"
  update --version 0.1.0 && fail "it goes to an older version"
  says "is older than"
  update --back || fail "going back"
  [ "$(version)" = 0.1.0 ] || fail "it isn't the version before"
  update || fail "updating again"
  touch $work/over
  wait
  read -r n failed <$work/written
  [ "$n" -gt 50 ] && [ "$failed" = 0 ] || { cat $work/lost; fail "$failed of $n requests were lost"; }
  stacship_file || fail "a file after the update"
  echo "$n rows were written meanwhile, and none was lost"
}

stays_with_what_works() {
  update && fail "it takes a version that doesn't run"
  says "Nothing was changed"
  [ "$(version)" = 0.1.1 ] || fail "the version that works is gone"
  curl -fsS -o /dev/null -H @$work/key $address/api/v1/data/notes || fail "the app doesn't work any more"
  echo "a version that doesn't run changes nothing"
}

"$@"
