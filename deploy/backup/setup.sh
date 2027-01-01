#!/usr/bin/env bash
# Save everything that this server's Postgres does to a storage elsewhere, encrypted. After it, a broken server loses at
# most about one minute. Run it as root on Ubuntu with Postgres 18 and pgBackRest. Running it again changes nothing.
# Usage: deploy/backup/setup.sh [settings, /etc/stacship/backup.env unless given]
set -euo pipefail
. "$(dirname "$0")/common.sh"

read_settings "${1:-/etc/stacship/backup.env}"
systemctl is-active --quiet "$service" || fail "Postgres isn't running. To bring back a lost server, use restore.sh"
write_config
write_postgres_settings
# Otherwise Postgres would keep everything until the storage knows this server.
if [ "$(sql "SHOW archive_mode")" = off ]; then
  echo "Restarting Postgres, which takes some seconds."
  systemctl restart "$service"
else
  systemctl reload "$service"
fi
# Only the first time. A copy that is being made would be in its way, and so is Postgres for a moment while it saves something.
if backrest info --output=json | python3 -c 'import json, sys; found = json.load(sys.stdin); sys.exit(bool(found) and found[0]["status"]["code"] not in (1, 3))'; then
  tries=60
  until backrest stanza-create; do
    code=$?
    tries=$((tries - 1))
    # 50 is a lock that someone else has.
    [ $code = 50 ] && [ $tries -gt 0 ] || exit $code
    sleep 1
  done
fi
# Refuses a storage that has the backup of another server.
backrest check
if [ "$(backrest info --output=json | python3 -c 'import json, sys; print(len(json.load(sys.stdin)[0]["backup"]))')" = 0 ]; then
  echo "Making the first copy."
  backrest --type=full backup
  sign
fi
write_timers
backrest info
echo
echo "Everything is saved at least once a minute, with a new copy every night."
echo "Keep the settings and APP_KEY in your password manager. Without them, nobody can read the backup."
