#!/usr/bin/env bash
# Try deploy/docker/compose.yml as a person would: start it, make an account with a link, build a small app with the command on
# this computer, stop and start it, let one part and then all of Docker crash, and update it. Then remove everything.
#
# Runs on this Mac, with Docker in the Linux machine `stacship` of Lima, whose ports appear on the Mac. With MACHINE= it uses
# the Docker of this computer. The programs come from this computer, and Docker loads its images from the internet, once.
#
# Needs the server for Linux: cargo zigbuild --release -p app --target aarch64-unknown-linux-gnu.2.36
# and the command for this computer: cargo build --release -p stacship-cli
# Takes about 85 seconds, once the images are there.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD machine=${MACHINE-stacship}
processor=$(uname -m | sed 's/arm64/aarch64/')
programs=${PROGRAMS:-$root/target/$processor-unknown-linux-gnu/release}
command=${COMMAND:-$root/target/release/stacship}
[ -x "$programs/app" ] && [ -x "$command" ] || { echo "Build the programs first. See the top of this script." >&2; exit 1; }
[ -d app/public/build ] || { echo "Build the pages first: cd app && bun --bun run build" >&2; exit 1; }
work=$(mktemp -d /private/tmp/stacship-docker.XXXXXX 2>/dev/null || mktemp -d)
address=http://localhost:8080 folder=/opt/docker-test
on() { if [ -n "$machine" ]; then limactl shell --workdir / "$machine" sudo "$@"; else "$@"; fi; }
[ -n "$machine" ] || folder=$work/docker
# The versions of this test have names of their own, so that a StacShip that someone really tries stays as it is.
compose() { on env STACSHIP_RELEASES=http://127.0.0.1:8032 STACSHIP_VERSION="$version" docker compose -p stacship-test -f $folder/compose.yml "$@"; }
version=0.0.1
clean_up() {
  compose down -v --remove-orphans >/dev/null 2>&1 || true
  on docker image rm stacship:0.0.1 stacship:0.0.2 stacship:0.0.3 >/dev/null 2>&1 || true
  on pkill -f "http.server 8032" || true
  rm -r "$work"
}
trap clean_up EXIT
trap 'exit 1' INT TERM
fail() { echo "FAILED: $1" >&2; tail -30 "$work/out" >&2 || true; exit 1; }
stacship() { STACSHIP_HOME=$work/home "$command" "$@"; }
page() { # file with the cookies, address, more for curl
  local jar=$work/$1 token
  shift
  touch "$jar"
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$jar" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o "$work/page" -w '%{http_code}' -b "$jar" -c "$jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}
row() { curl -fsS -m 60 -o "$work/out" -H "@$work/key" -H 'Content-Type: application/json' -d "{\"body\":\"$1\"}" $address/api/v1/data/notes; }
app_works() { # when
  (
    cd "$work/shop"
    stacship files download photos/a.bin "$work/again" --replace
    stacship agents run cashier --input 1 --watch
  ) >"$work/out" 2>&1 || fail "the app doesn't work $1"
  cmp "$work/photo" "$work/again" || fail "the file is another one $1"
  row "$1" || fail "writing a row $1"
}
starts() { # when
  local began=$SECONDS
  compose up -d --wait >"$work/out" 2>&1 || { compose logs --tail 20 >>"$work/out" 2>&1; fail "starting it $1"; }
  echo "$1: it answers after $((SECONDS - began)) seconds"
}

# Releases, as GitHub has them.
for number in 0.0.1 0.0.2 0.0.3; do
  file=stacship-server-$number-$processor
  mkdir -p "$work/releases/download/v$number"
  deploy/package.sh "$programs" "$work/pack/$file"
  echo $number >"$work/pack/$file/VERSION"
  COPYFILE_DISABLE=1 tar $([ "$(uname -s)" != Darwin ] || echo --no-xattrs) -C "$work/pack" -czf "$work/releases/download/v$number/$file.tar.gz" "$file"
  (cd "$work/releases/download/v$number" && shasum -a 256 -- *.tar.gz >SHA256SUMS)
done
echo more >>"$work/releases/download/v0.0.3/$file.tar.gz"
if [ -n "$machine" ]; then
  [ "$(limactl list "$machine" --format '{{.Status}}')" = Running ] || limactl start --tty=false "$machine" >/dev/null 2>&1
  COPYFILE_DISABLE=1 tar -C "$work" -cf - releases -C "$root/deploy/docker" compose.yml |
    limactl shell --workdir / "$machine" sh -c "sudo install -d -o \$(id -u) $folder && tar -xf - -C $folder 2>/dev/null"
else
  mkdir "$folder" && cp -R "$work/releases" deploy/docker/compose.yml "$folder"
fi
(on python3 -m http.server 8032 --bind 127.0.0.1 --directory $folder/releases >/dev/null 2>&1 &)
on systemctl start docker 2>/dev/null || true

# A setting of their own.
echo "SERVER_EMAIL=own@example.com" | on sh -c "cat >$folder/stacship.env"

version=0.0.3
compose build >"$work/out" 2>&1 && fail "it takes a program that isn't what the release says"
grep -q "isn't what the release says" "$work/out" || fail "it doesn't say why"
version=0.0.1
began=$SECONDS
compose build >"$work/out" 2>&1 || fail "building the image"
echo "built in $((SECONDS - began)) seconds"
starts "the first time"

[ "$(compose exec -T web printenv SERVER_EMAIL | tr -d '\r')" = own@example.com ] || fail "stacship.env"

# A person: account, command, app.
compose exec -T web stacship-server accounts:invite ada@example.com >"$work/out" 2>&1 || fail "accounts:invite"
link=$(sed -n 's|^ *\(http://localhost:8080/welcome/.*\)$|\1|p' "$work/out" | tr -d '\r')
[ "$(page ada "$link")" = 200 ] || fail "the link"
form='{"name":"Ada","password":"'$(openssl rand -hex 12)'"}'
[ "$(page ada "$link" -d "$form")" = 302 ] || fail "the account"
code=$( (stacship login $address || true) | sed -n 's/.*code=//p' | head -1)
page ada $address/cli -d "{\"code\":\"$code\",\"approve\":true}" >/dev/null
stacship login $address >"$work/out" 2>&1 || fail "logging in"
mkdir "$work/shop"
(
  cd "$work/shop"
  # The address isn't given again.
  stacship init --name shop
  printf '\n[buckets.photos]\n' >>stacship.toml
  echo 'CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text NOT NULL);' >migrations/1.sql
  echo 'CREATE POLICY every ON notes USING (true);' >policies/notes.sql
  cat >agents/cashier.rs <<'RUST'
use stacship::prelude::*;

/// Counts the notes.
#[stacship::agent]
async fn cashier(run: &Run, _event: Value) -> Result<u64> {
    run.step("count", run.db().table("notes").count()).await
}
RUST
  echo 'mod cashier;' >>agents/lib.rs
  stacship deploy
  stacship keys create server --secret --scopes data:read,data:write --env-file .env
  head -c 300000 /dev/urandom >"$work/photo"
  stacship files upload "$work/photo" photos/a.bin
) >"$work/out" 2>&1 || fail "a project"
sed -n 's/^STACSHIP_SECRET_KEY=/apikey: /p' "$work/shop/.env" >"$work/key"
app_works "at first"
echo "an account, a table, a file and an agent work"

# Copies of projects need Postgres's own programs in the image.
stacship_backup=$(compose exec -T web stacship-server backups:run 2>&1) || { echo "$stacship_backup" >"$work/out"; fail "a copy of the project"; }

# Nobody else in the network gets in.
if [ -n "$machine" ]; then
  other=$(on hostname -I | tr ' ' '\n' | grep -m1 -E '^[0-9]+\.')
  for port in 8080 3900 5432; do
    [ "$(on curl -s -o /dev/null -m 3 -w '%{http_code}' "http://$other:$port/up" || true)" = 000 ] || fail "others in the network reach port $port"
  done
fi
memory=$(on docker stats --no-stream --format '{{.Name}} {{.MemUsage}}' | awk '/^stacship-test/ { sum += $2 * ($2 ~ /GiB/ ? 1024 : $2 ~ /MiB/ ? 1 : 1 / 1024) } END { print int(sum) }')
echo "all parts together take $memory MB"

# Crashes. The storage alone, then everything.
compose kill storage >/dev/null 2>&1
row "without the storage" || fail "without the storage, rows don't work either"
starts "after the storage crashed"
app_works "after the storage crashed"
if [ -n "$machine" ]; then
  # As when the computer loses its power: nothing says goodbye.
  on sh -c 'systemctl kill -s KILL docker; pkill -9 -f [c]ontainerd-shim; systemctl restart docker'
  tries=120
  until curl -fsS -m 2 -o /dev/null $address/up 2>/dev/null; do tries=$((tries - 1)); [ $tries -gt 0 ] || { compose ps -a >"$work/out" 2>&1; fail "it doesn't come back with Docker"; }; sleep 0.5; done
  echo "it comes back by itself after Docker crashed"
  sleep 3
  app_works "after Docker crashed"
fi

compose down >/dev/null 2>&1
version=0.0.2
starts "after stopping it, with a new version"
[ "$(compose exec -T web cat VERSION | tr -d '\r')" = 0.0.2 ] || fail "it's still the old version"
app_works "with a new version"

compose down -v >/dev/null 2>&1
[ -z "$(on docker volume ls -q --filter label=com.docker.compose.project=stacship-test)" ] || fail "volumes are left"
echo "PASSED"
