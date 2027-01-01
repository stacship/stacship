#!/bin/bash
# In the containers of compose.yml: starts one part of StacShip, or runs any command of it, such as
# docker compose exec web stacship-server accounts:invite ada@example.com
set -eu
keys=/keys
case "${1:-}" in
  # Makes what the others need, once. Then it only holds the network that they share.
  base)
    umask 077
    if [ ! -f $keys/stacship.env ]; then
      key=GK$(openssl rand -hex 12) secret=$(openssl rand -hex 32)
      openssl rand -hex 24 | tr -d '\n' >$keys/postgres
      cat >$keys/storage.env <<ENV
GARAGE_RPC_SECRET=$(openssl rand -hex 32)
GARAGE_DEFAULT_ACCESS_KEY=$key
GARAGE_DEFAULT_SECRET_KEY=$secret
GARAGE_DEFAULT_BUCKET=stacship
ENV
      cat >$keys/new <<ENV
APP_KEY=base64:$(openssl rand -base64 32)
DATABASE_URL=postgres://postgres:$(cat $keys/postgres)@127.0.0.1:5432/stacship
AWS_ACCESS_KEY_ID=$key
AWS_SECRET_ACCESS_KEY=$secret
ENV
      # The last one, so that an attempt that ended halfway starts again.
      mv $keys/new $keys/stacship.env
    fi
    chown -R nobody $keys /state /files
    touch /run/ready
    exec setpriv --reuid=nobody --regid=nogroup --clear-groups sleep infinity
    ;;
  is-open)
    exec 3<>"/dev/tcp/127.0.0.1/$2"
    exit
    ;;
  storage)
    set -a
    . $keys/storage.env
    export RUST_LOG=${RUST_LOG:-garage=warn}
    cat >/tmp/garage.toml <<CONFIG
metadata_dir = "/files/meta"
data_dir = "/files/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:3901"
rpc_public_addr = "127.0.0.1:3901"
[s3_api]
s3_region = "garage"
api_bind_addr = "0.0.0.0:$FILES_PORT"
CONFIG
    exec garage -c /tmp/garage.toml server --single-node --default-bucket
    ;;
esac

set -a
. $keys/stacship.env
# Only people with a link get an account, as on a server. No email is needed for that.
: "${SIGN_UPS_A_DAY=0}"
set +a
cd /opt/stacship
if [ "${1:-}" = prepare ]; then
  ./app migrate --force
  ./app projects:upgrade
  exec ./app storage:prepare
fi
exec ./app "$@"
