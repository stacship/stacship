#!/usr/bin/env bash
# Keep files and backups on this server itself, with Garage, a small S3 storage. For a server without Cloudflare R2 or Amazon
# S3, such as one at home. With one disk, everything is gone when that disk breaks: the backup, too.
#
# Run it as root after deploy/setup.sh. Running it again changes nothing. A storage that is set already stays as it is.
# Usage: deploy/storage/setup.sh
set -euo pipefail
cd "$(dirname "$0")"
. ../server/common.sh
[ "$(id -u)" = 0 ] || fail "run this as root"
[ -f "$settings" ] || fail "run deploy/setup.sh first"
version=2.6.0 port=8443 folder=/var/lib/garage
domain=$(setting APP_URL | sed 's|^https*://||; s|/.*||')
endpoint=https://$domain:$port
case "$(setting AWS_ENDPOINT)" in '' | "$endpoint") ;; *) fail "there is another storage in $settings already" ;; esac
processor=$(uname -m)
case $processor in
  x86_64) sum=c270bd65431ca32f0b0d5df23bab71e3b64a08517fdf9037968f146ed17c51c7 ;;
  aarch64) sum=529903efab83da4a0284e66891edcec6491af26e2dacca148f860245d39e7ff4 ;;
  *) fail "Garage has no program for $processor that was tried" ;;
esac

if ! /usr/local/bin/garage --version 2>/dev/null | grep -q "v$version"; then
  echo "- Getting Garage $version"
  new=$(mktemp /usr/local/bin/garage.XXXXXX)
  trap 'rm -f "$new"' EXIT
  curl -fsSL -o "$new" "https://garagehq.deuxfleurs.fr/_releases/v$version/$processor-unknown-linux-musl/garage"
  echo "$sum  $new" | sha256sum -c --quiet || fail "the program isn't the one that was tried"
  chmod 755 "$new"
  mv "$new" /usr/local/bin/garage
fi

getent passwd garage >/dev/null || useradd --system --home-dir $folder --shell /usr/sbin/nologin garage
install -d -o garage -g garage -m 700 $folder
if [ ! -f /etc/stacship/garage.env ]; then
  (
    umask 077
    cat >/etc/stacship/garage.env <<ENV
# Written by StacShip's deploy/storage/setup.sh.
GARAGE_RPC_SECRET=$(openssl rand -hex 32)
GARAGE_DEFAULT_ACCESS_KEY=GK$(openssl rand -hex 12)
GARAGE_DEFAULT_SECRET_KEY=$(openssl rand -hex 32)
GARAGE_DEFAULT_BUCKET=stacship
ENV
  )
fi
cat >/etc/garage.toml <<CONF
# Written by StacShip's deploy/storage/setup.sh.
metadata_dir = "$folder/meta"
data_dir = "$folder/files"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:3901"
rpc_public_addr = "127.0.0.1:3901"
[s3_api]
s3_region = "garage"
api_bind_addr = "127.0.0.1:3900"
CONF
cat >/etc/systemd/system/garage.service <<UNIT
# Written by StacShip's deploy/storage/setup.sh.
[Unit]
Description=Garage: files and backups on this server
After=network.target
StartLimitIntervalSec=0

[Service]
User=garage
EnvironmentFile=/etc/stacship/garage.env
Environment=RUST_LOG=garage=warn
ExecStart=/usr/local/bin/garage -c /etc/garage.toml server --single-node --default-bucket
Restart=always
RestartSec=1
LimitNOFILE=65536
MemoryMax=1G
ProtectSystem=strict
ReadWritePaths=$folder
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
NoNewPrivileges=yes
CapabilityBoundingSet=
UMask=0077

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --quiet garage
systemctl restart garage
set -a
. /etc/stacship/garage.env
set +a
garage() { /usr/local/bin/garage -c /etc/garage.toml "$@"; }
tries=60
until garage bucket info stacship >/dev/null 2>&1; do
  tries=$((tries - 1))
  [ $tries -gt 0 ] || fail "Garage didn't start. See: journalctl -u garage"
  sleep 0.5
done
# One for the daily copies of projects, and one for the copy of the whole server.
for bucket in stacship-copies stacship-server; do
  garage bucket info $bucket >/dev/null 2>&1 || garage bucket create $bucket >/dev/null
  garage bucket allow --read --write --owner $bucket --key "$GARAGE_DEFAULT_ACCESS_KEY" >/dev/null
done

# Over HTTPS, because apps get addresses of files that lead right here.
install -d /etc/caddy/sites
cat >/etc/caddy/sites/storage.caddy <<CADDY
# Written by StacShip's deploy/storage/setup.sh.
$domain:$port {
	reverse_proxy 127.0.0.1:3900
}
CADDY
systemctl reload-or-restart caddy
# On a new server, the certificate takes a moment, and the backup needs it right away.
tries=90
until curl -s -o /dev/null -m 5 "$endpoint"; do
  tries=$((tries - 1))
  [ $tries -gt 0 ] || fail "there is no certificate for $domain yet. Does the domain point to this server, and are the ports 80 and 443 open at your provider? Look with: journalctl -u caddy -n 50. Then run this again"
  sleep 1
done
set_to() { # name, value; the value has no | in it
  if grep -q "^$1=" "$settings"; then sed -i "s|^$1=.*|$1=$2|" "$settings"; else echo "$1=$2" >>"$settings"; fi
}
set_to AWS_ENDPOINT "$endpoint"
set_to AWS_DEFAULT_REGION garage
set_to AWS_BUCKET stacship
set_to AWS_USE_PATH_STYLE_ENDPOINT true
set_to AWS_ACCESS_KEY_ID "$GARAGE_DEFAULT_ACCESS_KEY"
set_to AWS_SECRET_ACCESS_KEY "$GARAGE_DEFAULT_SECRET_KEY"
set_to BACKUP_BUCKET stacship-copies
case ",$(setting FIREWALL_PORTS | tr -d ' ')," in
  *,$port,*) ;;
  *) set_to FIREWALL_PORTS "$(setting FIREWALL_PORTS | sed 's/..*/&,/')$port" ;;
esac
if [ ! -f /etc/stacship/backup.env ]; then
  (
    umask 077
    cat >/etc/stacship/backup.env <<ENV
# Written by StacShip's deploy/storage/setup.sh. This copy is on the same disk as everything else, so it helps after a mistake,
# but not when the disk breaks. deploy/backup/settings.example says how to use a storage elsewhere.
BACKUP_S3_ENDPOINT=$domain
BACKUP_S3_PORT=$port
BACKUP_S3_REGION=garage
BACKUP_S3_BUCKET=stacship-server
BACKUP_S3_KEY=$GARAGE_DEFAULT_ACCESS_KEY
BACKUP_S3_SECRET=$GARAGE_DEFAULT_SECRET_KEY
BACKUP_PASSWORD=$(openssl rand -base64 32)
ENV
  )
fi
../setup.sh
if [ -e $root/current ]; then
  $root/current/deploy/server/release.sh --again
  stacship-server storage:prepare
fi
[ -n "${STACSHIP_INSTALLS:-}" ] || echo "Files go to $endpoint now."
