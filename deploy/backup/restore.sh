#!/usr/bin/env bash
# Bring a lost server's Postgres back from the storage, on a new one with Postgres 18 and pgBackRest. Run it as root,
# with the same settings as before. The old server must be off for good, or both would write into the same backup.
# Usage: deploy/backup/restore.sh [--until "2027-03-01 09:30:00+00"] [--replace] [settings, /etc/stacship/backup.env unless given]
#   --until    Go back to this second instead of the last one
#   --replace  This Postgres already has databases. They're moved aside, and never deleted
set -euo pipefail
. "$(dirname "$0")/common.sh"

until= replace=
settings=/etc/stacship/backup.env
while [ $# -gt 0 ]; do
  case $1 in
    --until) until=${2:?--until needs a time}; shift ;;
    --replace) replace=yes ;;
    -*) fail "there is no option $1" ;;
    *) settings=$1 ;;
  esac
  shift
done
read_settings "$settings"
write_config
backrest info --output=json | python3 -c 'import json, sys; found = json.load(sys.stdin); sys.exit(not (found and found[0]["backup"]))' ||
  fail "the storage has no backup, or these settings don't open it"
if [ -z "$replace" ]; then
  systemctl start "$service" || fail "Postgres doesn't start, so nobody can tell what is in it. Add --replace to move it aside"
  [ "$(sql "SELECT count(*) FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres'")" = 0 ] ||
    fail "this Postgres already has databases. Add --replace to move them aside"
fi

started=$(date +%s)
systemctl stop "$service"
if [ -d "$data" ]; then
  aside=$data.before-$(date +%Y%m%d-%H%M%S)
  mv "$data" "$aside"
  echo "What was there is in $aside now. Remove it once all is well."
fi
install -d -o postgres -g postgres -m 700 "$data"
# Writing goes on after it, so the new server continues the same backup.
if [ -n "$until" ]; then
  backrest --type=time --target="$until" --target-action=promote restore
else
  backrest restore
fi
write_postgres_settings
systemctl start "$service"
tries=3600
until [ "$(sql "SELECT pg_is_in_recovery()" 2>/dev/null)" = f ]; do
  tries=$((tries - 1))
  [ $tries -gt 0 ] || fail "Postgres is still going through what happened since the last copy. See: journalctl -u $service"
  sleep 1
done
backrest check
write_timers
sign
echo
echo "The server is back after $(($(date +%s) - started)) seconds, with $(sql "SELECT count(*) FROM pg_database WHERE NOT datistemplate") databases."
echo "Its APP_KEY has to be the one from before. Otherwise nobody can read the projects' secrets."
