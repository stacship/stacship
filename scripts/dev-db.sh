#!/bin/sh
# Private Postgres 18 for StacShip development, separate from any other server.
# Usage: scripts/dev-db.sh start|stop|status
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
bin=${PG_BIN:-/opt/homebrew/opt/postgresql@18/bin}
data="$root/.data/postgres"
port=${STACSHIP_DB_PORT:-54318}

case "${1:-start}" in
  start)
    if [ ! -d "$data" ]; then
      mkdir -p "$root/.data"
      # Local trust auth: this server only listens on localhost.
      "$bin/initdb" -D "$data" -U postgres --auth=trust --encoding=UTF8 --locale=C >/dev/null
    fi
    # Projects do need their password, so a wrong one shows up in development too.
    rule='host all /^p_.*_login$ 127.0.0.1/32 scram-sha-256'
    if ! grep -qxF "$rule" "$data/pg_hba.conf"; then
      { echo "$rule"; cat "$data/pg_hba.conf"; } >"$data/pg_hba.conf.new"
      mv "$data/pg_hba.conf.new" "$data/pg_hba.conf"
      "$bin/pg_ctl" -D "$data" reload >/dev/null 2>&1 || true
    fi
    "$bin/pg_ctl" -D "$data" status >/dev/null 2>&1 ||
      "$bin/pg_ctl" -D "$data" -w -l "$root/.data/postgres.log" \
        -o "-p $port -c listen_addresses=127.0.0.1 -c unix_socket_directories=''" start
    ;;
  stop) "$bin/pg_ctl" -D "$data" -m fast stop ;;
  status) "$bin/pg_ctl" -D "$data" status ;;
  *) echo "usage: $0 start|stop|status" >&2; exit 2 ;;
esac
