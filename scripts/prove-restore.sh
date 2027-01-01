#!/usr/bin/env bash
# A server that saves everything it does to a storage elsewhere is destroyed, and comes back from there.
# Runs on Linux, as the user `postgres`, with Postgres 18, pgBackRest and Caddy. pgBackRest only speaks HTTPS, so Caddy
# stands in front of the storage. Needs AWS_ENDPOINT, AWS_BUCKET and its two keys. Takes about 90 seconds.
# Usage: scripts/prove-restore.sh [MB of data, 1000 unless given]
set -euo pipefail
bin=${PG_BIN:-/usr/lib/postgresql/18/bin}
work=$(mktemp -d)
port=54341
megabytes=${1:-1000}
caddy= writer=
clean_up() {
  [ -z "$writer" ] || kill "$writer" 2>/dev/null || true
  "$bin/pg_ctl" -D "$work/data" -m immediate stop >/dev/null 2>&1 || true
  pgbackrest --config="$work/pgbackrest.conf" --stanza=main stop >/dev/null 2>&1 || true
  pgbackrest --config="$work/pgbackrest.conf" --stanza=main --force stanza-delete >"$work/out" 2>&1 || { echo "LEFT BEHIND: the copy" >&2; tail -5 "$work/out" >&2; }
  [ -z "$caddy" ] || kill "$caddy" 2>/dev/null || true
  rm -rf "$work"
}
trap clean_up EXIT
trap 'exit 1' INT TERM HUP
fail() { echo "FAILED: $1" >&2; tail -20 "$work/out" >&2 || true; exit 1; }
sql() { "$bin/psql" -X -Atq -v ON_ERROR_STOP=1 -h 127.0.0.1 -p $port -U postgres postgres -c "$1"; }
now() { date +%s.%N; }
since() { awk -v a="$1" -v b="$(now)" 'BEGIN { printf "%.1f s", b - a }'; }
backrest() { pgbackrest --config="$work/pgbackrest.conf" --stanza=main --log-level-console=warn "$@" >"$work/out" 2>&1 || fail "pgbackrest $*"; }

printf '{\n  admin off\n  storage file_system %s\n  skip_install_trust\n}\nhttps://localhost:9443 {\n  tls internal\n  reverse_proxy %s\n}\n' \
  "$work/caddy" "$AWS_ENDPOINT" >"$work/Caddyfile"
setsid caddy run --config "$work/Caddyfile" --adapter caddyfile >"$work/caddy.log" 2>&1 & caddy=$!
mkdir -p "$work"/{spool,lock,log}
umask 077
cat >"$work/pgbackrest.conf" <<CONF
[global]
repo1-type=s3
repo1-path=/proof-restore-$(date +%s)
repo1-s3-endpoint=localhost
repo1-storage-port=9443
repo1-storage-verify-tls=n
repo1-s3-uri-style=path
repo1-s3-region=${AWS_DEFAULT_REGION:-garage}
repo1-s3-bucket=$AWS_BUCKET
repo1-s3-key=$AWS_ACCESS_KEY_ID
repo1-s3-key-secret=$AWS_SECRET_ACCESS_KEY
repo1-cipher-type=aes-256-cbc
repo1-cipher-pass=$(head -c 32 /dev/urandom | base64)
repo1-bundle=y
repo1-block=y
repo1-retention-full=2
compress-type=zst
process-max=2
start-fast=y
spool-path=$work/spool
lock-path=$work/lock
log-path=$work/log
[main]
pg1-path=$work/data
pg1-port=$port
pg1-socket-path=$work
CONF
"$bin/initdb" -D "$work/data" -U postgres --auth=trust -k --encoding=UTF8 --locale=C.UTF-8 >/dev/null
cat >>"$work/data/postgresql.conf" <<CONF
port = $port
listen_addresses = '127.0.0.1'
unix_socket_directories = '$work'
archive_mode = on
archive_command = 'pgbackrest --config=$work/pgbackrest.conf --stanza=main archive-push %p'
archive_timeout = ${ARCHIVE_TIMEOUT:-60}
wal_compression = zstd
CONF
"$bin/pg_ctl" -D "$work/data" -w -l "$work/postgres.log" start >/dev/null
sql "CREATE TABLE filler AS SELECT n, md5(n::text) AS a, md5(random()::text) AS b FROM generate_series(1, $megabytes * 9200) n; CREATE TABLE ticks (at timestamptz PRIMARY KEY DEFAULT clock_timestamp())"
backrest stanza-create
backrest check
started=$(now); backrest --type=full backup
echo "the first copy of $(sql "SELECT pg_size_pretty(sum(pg_database_size(oid))) FROM pg_database"): $(since "$started")"
sql "UPDATE filler SET b = 'changed' WHERE n <= $megabytes * 92"
started=$(now); backrest --type=incr backup
echo "a copy of what changed since: $(since "$started")"
pgbackrest --config="$work/pgbackrest.conf" --stanza=main info --output=json | python3 -c "
import json, sys
for b in json.load(sys.stdin)[0]['backup']: print('  ', b['type'], round(b['info']['repository']['delta'] / 1e6, 1), 'MB in the storage')"

# Someone writes twenty times a second until the server is gone, and notes what was confirmed.
while sql "INSERT INTO ticks DEFAULT VALUES RETURNING extract(epoch FROM at)"; do sleep 0.05; done >"$work/confirmed" 2>/dev/null & writer=$!
sleep "${WRITES_FOR:-40}"
sum=$(sql "SELECT md5(string_agg(n || b, '' ORDER BY n)) FROM filler WHERE n % 50 = 0")
# All its processes at once, as when the power goes off, so nothing gets out any more.
postmaster=$(head -1 "$work/data/postmaster.pid")
kill -9 "$postmaster" $(pgrep -P "$postmaster") $(pgrep -f "archive-push" || true) 2>/dev/null || true
wait "$writer" 2>/dev/null || true; writer=
rm -rf "$work/data"
last=$(tail -1 "$work/confirmed")
echo "destroyed after $(wc -l <"$work/confirmed") confirmed rows"

started=$(now)
backrest restore
echo "files are back after $(since "$started")"
"$bin/pg_ctl" -D "$work/data" -w -t 600 -l "$work/postgres.log" start >/dev/null || fail "starting"
until [ "$(sql "SELECT pg_is_in_recovery()")" = f ]; do sleep 0.2; done
echo "back after $(since "$started"): $(sql "SELECT count(*) || ' rows' FROM ticks")"
echo "lost: the last $(sql "SELECT round($last - extract(epoch FROM max(at)), 1) FROM ticks") s"
[ "$(sql "SELECT md5(string_agg(n || b, '' ORDER BY n)) FROM filler WHERE n % 50 = 0")" = "$sum" ] || fail "rows differ"
sql "INSERT INTO ticks DEFAULT VALUES" && echo "all other rows are the same, and it can be written to"
