#!/bin/sh
# Private Garage, an S3 server for files, for StacShip development and its tests. Only runs between start and stop.
# Usage: scripts/dev-storage.sh start|stop|status|env
# Install it with `brew install garage`. `env` prints the settings that tests and the app need, with its keys.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
data="$root/.data/storage"
port=${STACSHIP_STORAGE_PORT:-54390}
bucket=stacship-dev

running() { [ -f "$data/pid" ] && kill -0 "$(cat "$data/pid")" 2>/dev/null; }

case "${1:-start}" in
  start)
    command -v garage >/dev/null || { echo "Garage is missing. Run: brew install garage" >&2; exit 1; }
    running && exit 0
    if [ ! -f "$data/keys" ]; then
      mkdir -p "$data"
      chmod 700 "$data"
      # Made here for this computer only, and `.data` isn't in git.
      (
        umask 077
        {
          echo "GARAGE_DEFAULT_ACCESS_KEY=GK$(openssl rand -hex 12)"
          echo "GARAGE_DEFAULT_SECRET_KEY=$(openssl rand -hex 32)"
          echo "GARAGE_RPC_SECRET=$(openssl rand -hex 32)"
        } >"$data/keys"
      )
    fi
    cat >"$data/config.toml" <<CONFIG
metadata_dir = "$data/meta"
data_dir = "$data/files"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:$((port + 1))"
rpc_public_addr = "127.0.0.1:$((port + 1))"
[s3_api]
s3_region = "garage"
api_bind_addr = "127.0.0.1:$port"
CONFIG
    set -a
    . "$data/keys"
    GARAGE_DEFAULT_BUCKET=$bucket
    set +a
    RUST_LOG=garage=warn nohup garage -c "$data/config.toml" server --single-node --default-bucket \
      >"$root/.data/storage.log" 2>&1 &
    echo $! >"$data/pid"
    for _ in $(seq 50); do
      # It answers without a signature with an error, which is enough to know that it runs.
      curl -s -o /dev/null "http://127.0.0.1:$port/" && exit 0
      sleep 0.1
    done
    echo "Garage didn't start. See .data/storage.log" >&2
    exit 1
    ;;
  stop)
    running && kill "$(cat "$data/pid")"
    rm -f "$data/pid"
    ;;
  status) if running; then echo "running on port $port"; else echo "stopped"; exit 1; fi ;;
  env)
    . "$data/keys"
    echo "AWS_ENDPOINT=http://127.0.0.1:$port"
    echo "AWS_DEFAULT_REGION=garage"
    echo "AWS_BUCKET=$bucket"
    echo "AWS_USE_PATH_STYLE_ENDPOINT=true"
    echo "AWS_ACCESS_KEY_ID=$GARAGE_DEFAULT_ACCESS_KEY"
    echo "AWS_SECRET_ACCESS_KEY=$GARAGE_DEFAULT_SECRET_KEY"
    ;;
  *) echo "usage: $0 start|stop|status|env" >&2; exit 2 ;;
esac
