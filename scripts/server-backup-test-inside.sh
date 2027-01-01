#!/usr/bin/env bash
# The part of scripts/server-backup-test.sh that runs on the Linux machine, as root.
set -euo pipefail
eval "$(cat | sed 's/=\(.*\)/='"'"'\1'"'"'/')"
cd /tmp/backup-test
service=postgresql@18-main
work=$(mktemp -d)
chmod 755 "$work"
caddy= writer=
clean_up() {
  [ -z "$writer" ] || kill "$writer" 2>/dev/null || true
  systemctl disable --now --quiet stacship-backup-full.timer stacship-backup-diff.timer 2>/dev/null || true
  rm -f /etc/systemd/system/stacship-backup* /etc/postgresql/18/main/conf.d/stacship-backup.conf
  rm -rf /var/lib/stacship-backup
  systemctl daemon-reload
  systemctl stop $service || true
  if [ -f /etc/pgbackrest.conf ]; then
    runuser -u postgres -- pgbackrest --stanza=main stop >/dev/null 2>&1 || true
    runuser -u postgres -- pgbackrest --stanza=main --force stanza-delete >/dev/null 2>&1 || echo "LEFT BEHIND: the copy" >&2
    runuser -u postgres -- pgbackrest --stanza=main start >/dev/null 2>&1 || true
  fi
  [ -z "$caddy" ] || kill "$caddy" 2>/dev/null || true
  rm -rf "$work" /etc/pgbackrest.conf /var/lib/postgresql/18/main.before-* /tmp/backup-test
}
trap clean_up EXIT
trap 'exit 1' INT TERM HUP
fail() { echo "FAILED: $1" >&2; tail -20 "$work/out" >&2 || true; exit 1; }
sql() { runuser -u postgres -- psql -X -Atq -v ON_ERROR_STOP=1 "${2:-postgres}" -c "$1"; }

# pgBackRest only speaks HTTPS, and the storage for tests doesn't.
printf '{\n  admin off\n  storage file_system %s\n  skip_install_trust\n}\nhttps://localhost:9443 {\n  tls internal\n  reverse_proxy %s\n}\n' "$work/caddy" "$STORAGE" >"$work/Caddyfile"
setsid caddy run --config "$work/Caddyfile" --adapter caddyfile >"$work/caddy.log" 2>&1 & caddy=$!
cat >"$work/backup.env" <<ENV
BACKUP_S3_ENDPOINT=localhost
BACKUP_S3_PORT=9443
BACKUP_S3_VERIFY=n
BACKUP_S3_REGION=garage
BACKUP_S3_BUCKET=$BUCKET
BACKUP_S3_KEY=$KEY
BACKUP_S3_SECRET=$SECRET
BACKUP_PASSWORD=short
BACKUP_PATH=/server-backup-test-$(date +%s)
ENV
# An empty Postgres of its own, as on a new server.
pg_lsclusters -h | grep -q '^18 main' && pg_dropcluster --stop 18 main
pg_createcluster 18 main >/dev/null
systemctl start $service

deploy/backup/setup.sh "$work/backup.env" >"$work/out" 2>&1 && fail "it took a short password"
grep -q "too short" "$work/out" || fail "it doesn't say that the password is short"
sed -i "s|^BACKUP_PASSWORD=.*|BACKUP_PASSWORD=$(openssl rand -base64 32)|" "$work/backup.env"
sql "CREATE DATABASE shop"
sql "CREATE TABLE filler AS SELECT n, md5(n::text) AS a FROM generate_series(1, 2000000) n; CREATE TABLE ticks (at timestamptz DEFAULT clock_timestamp())" shop
deploy/backup/setup.sh "$work/backup.env" >"$work/out" 2>&1 || fail "setup.sh"
deploy/backup/setup.sh "$work/backup.env" >"$work/out" 2>&1 || fail "setup.sh, the second time"
[ "$(stat -c '%a %U:%G' /etc/pgbackrest.conf "$work/backup.env" | tr '\n' ' ')" = "640 root:postgres 600 root:root " ] || fail "others can read the keys"
[ "$(systemctl list-timers --all | grep -c stacship-backup)" = 2 ] || fail "there are no timers"
rm /var/lib/stacship-backup/last
systemctl start stacship-backup@diff.service || fail "the nightly copy"
[ -f /var/lib/stacship-backup/last ] || fail "the nightly copy leaves no sign for server:check"
echo "saved: $(sql "SELECT pg_size_pretty(sum(pg_database_size(oid))) FROM pg_database"), with a copy every night"

sql "UPDATE filler SET a = 'changed' WHERE n % 100 = 0" shop
sum=$(sql "SELECT md5(string_agg(a, '' ORDER BY n)) FROM filler" shop)
sleep 2
moment=$(sql "SELECT clock_timestamp()")
sleep 1
sql "DROP TABLE filler" shop
while sql "INSERT INTO ticks DEFAULT VALUES RETURNING extract(epoch FROM at)" shop; do sleep 0.05; done >"$work/confirmed" 2>/dev/null & writer=$!
# The log is sent once a minute.
sleep "${WRITES_FOR:-75}"
# As when the power goes off and the disk is gone.
systemctl kill -s KILL $service || true
pkill -9 -f archive-push || true
wait "$writer" 2>/dev/null || true; writer=
systemctl stop $service || true
pg_dropcluster --stop 18 main
last=$(tail -1 "$work/confirmed")
echo "destroyed after $(wc -l <"$work/confirmed") confirmed rows"

# A new server.
pg_createcluster 18 main >/dev/null
systemctl start $service
sql "CREATE DATABASE precious"
deploy/backup/restore.sh "$work/backup.env" >"$work/out" 2>&1 && fail "it replaced a Postgres that has a database"
grep -q -- "--replace" "$work/out" || fail "it doesn't say how to go on"
sql "DROP DATABASE precious"
deploy/backup/restore.sh "$work/backup.env" >"$work/out" 2>&1 || fail "restore.sh"
grep "is back after" "$work/out"
lost=$(sql "SELECT round($last - extract(epoch FROM max(at)), 1) FROM ticks" shop)
[ -n "$lost" ] || fail "no row came back"
echo "lost: the last $lost s of $(sql "SELECT count(*) FROM ticks" shop) rows"
[ "$(sql "SELECT $lost < 65")" = t ] || fail "that's more than a minute"
[ "$(sql "SELECT to_regclass('filler') IS NULL" shop)" = t ] || fail "the dropped table is back"
sql "INSERT INTO ticks DEFAULT VALUES" shop
[ "$(systemctl list-timers --all | grep -c stacship-backup)" = 2 ] || fail "the new server isn't saved"

# Someone dropped a table for all, so the whole server goes back to the second before.
deploy/backup/restore.sh --replace --until "$moment" "$work/backup.env" >"$work/out" 2>&1 || fail "restore.sh --until"
[ "$(sql "SELECT md5(string_agg(a, '' ORDER BY n)) FROM filler" shop)" = "$sum" ] || fail "the rows of the dropped table"
[ "$(sql "SELECT count(*) FROM ticks" shop)" = 0 ] || fail "there are rows from later"
echo "PASSED: a lost server came back, and one went back to an earlier second, with every row"
