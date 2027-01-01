#!/usr/bin/env bash
# Prepare an Ubuntu server for StacShip: Postgres 18, HTTPS with Caddy, a firewall, and StacShip's services. Run it as root,
# on a server that does nothing else. Running it again brings everything to what this version needs, and keeps all data and
# all settings. deploy/ship.sh brings StacShip itself afterwards. deploy/install.sh does both on a server.
#
# Usage: deploy/setup.sh <domain> <your email>      the first time, such as: deploy/setup.sh stacship.example.com ada@example.com
#        deploy/setup.sh                            later
set -euo pipefail
cd "$(dirname "$0")"
. server/common.sh
[ "$(id -u)" = 0 ] || fail "run this as root"
. /etc/os-release
case "$ID" in ubuntu | debian) ;; *) fail "this needs Ubuntu 24.04 or newer, or Debian 12" ;; esac
domain=${1:-} email=${2:-}
if [ ! -f "$settings" ]; then
  [[ "$domain" =~ ^[a-z0-9.-]+\.[a-z0-9-]+$ && "$email" == *@*.* ]] || fail "the first time, say for whom: deploy/setup.sh stacship.example.com ada@example.com"
fi
say() { echo "- $1"; }
# Whether a file changed, so that nothing is restarted for no reason.
write() { # file, mode, owner; the content comes from the input
  local new
  new=$(mktemp "$1.XXXXXX")
  cat >"$new"
  chmod "$2" "$new"
  chown "$3" "$new"
  if cmp -s "$new" "$1"; then rm "$new"; return 1; fi
  mv "$new" "$1"
}

units_changed=''

install_programs() {
  local missing=()
  export DEBIAN_FRONTEND=noninteractive
  for program in curl:curl gpg:gpg openssl:openssl ss:iproute2 runuser:util-linux nft:nftables python3:python3 unattended-upgrade:unattended-upgrades; do
    command -v "${program%%:*}" >/dev/null || missing+=("${program##*:}")
  done
  if [ ! -x /usr/lib/postgresql/18/bin/postgres ] || ! command -v pgbackrest >/dev/null; then
    # Postgres's own archive, which has version 18 for every Ubuntu.
    apt-get update -q >/dev/null
    apt-get install -yq postgresql-common ca-certificates >/dev/null
    /usr/share/postgresql-common/pgdg/apt.postgresql.org.sh -y >/dev/null
    missing+=(postgresql-18 pgbackrest)
  fi
  if ! command -v caddy >/dev/null; then
    apt-get install -yq curl gpg >/dev/null
    curl -fsSL https://dl.cloudsmith.io/public/caddy/stable/gpg.key | gpg --dearmor --yes -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
    curl -fsSL https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt -o /etc/apt/sources.list.d/caddy-stable.list
    missing+=(caddy)
  fi
  [ ${#missing[@]} -gt 0 ] || return 0
  say "Installing ${missing[*]}"
  apt-get update -q >/dev/null
  apt-get install -yq "${missing[@]}" >/dev/null
  # A new version of the C library among them starts systemd itself again, which then answers nobody for a moment.
  sleep 1
  local tries=60
  until systemctl show --property=Version >/dev/null 2>&1; do
    tries=$((tries - 1))
    [ $tries -gt 0 ] || fail "systemd doesn't answer after the installation. Restart the server, and run this again"
    sleep 0.5
  done
}

prepare_postgres() {
  local memory shared most changed='' folder=/etc/postgresql/18/main unit=postgresql@18-main
  [ -d $folder ] || pg_createcluster 18 main >/dev/null
  memory=$(awk '/^MemTotal/ { print int($2 / 1024) }' /proc/meminfo)
  shared=$((memory / 5))
  # What one connection can use, on top of what all of them share. SQL can raise work_mem for itself, and Postgres can't
  # forbid it. This limit ends the query, where Linux would end the whole server.
  most=$((shared + 1024))
  # Ubuntu's own Postgres reads this folder, but not every way of making one sets that.
  install -d -o postgres -g postgres $folder/conf.d
  grep -q "^include_dir = 'conf.d'" $folder/postgresql.conf || echo "include_dir = 'conf.d'" >>$folder/postgresql.conf
  write $folder/conf.d/stacship.conf 644 postgres:postgres <<CONF && changed=yes
# Written by StacShip's deploy/setup.sh. Your own changes go into another file here that sorts after this one.
listen_addresses = 'localhost'
max_connections = 200
shared_buffers = ${shared}MB
effective_cache_size = $((memory / 2))MB
maintenance_work_mem = 128MB
max_wal_size = 2GB
checkpoint_timeout = 15min
# With the usual 64, one project could take all of them before the watchdog looks.
max_locks_per_transaction = 1024
# Nobody's query takes the processors of others, and nobody's messages fill the disk (128 MB instead of 8 GB).
max_parallel_workers_per_gather = 0
max_notify_queue_pages = 16384
jit = off
# After a crash, looking at every file of a thousand databases would take minutes.
recovery_init_sync_method = syncfs
$([ "$(stat -f -c %T /var/lib/postgresql)" != xfs ] || echo 'file_copy_method = clone')
CONF
  install -d /etc/systemd/system/$unit.service.d
  write /etc/systemd/system/$unit.service.d/stacship.conf 644 root:root <<UNIT && { systemctl daemon-reload; changed=yes; }
# Written by StacShip's deploy/setup.sh.
[Service]
LimitAS=${most}M
UNIT
  systemctl enable --quiet $unit 2>/dev/null || true
  if [ -n "$changed" ]; then
    say "Starting Postgres with its settings"
    systemctl restart $unit
  else
    systemctl start $unit
  fi
}

make_settings() {
  getent passwd $service_user >/dev/null || useradd --system --home-dir $state --shell /usr/sbin/nologin $service_user
  install -d -o root -g root -m 755 $root $root/releases /var/lib/stacship-backup
  install -d -o $service_user -g $service_user -m 750 $state $state/storage $state/server
  install -d -o root -g $service_user -m 750 /etc/stacship
  if [ ! -f $settings ]; then
    say "Making $settings with new keys"
    (umask 077; cat >$settings) <<ENV
# StacShip's settings on this server. After a change: stacship-server restart
# A value with a space, # or \$ needs quotes: 'like this'
# Keep a copy of APP_KEY in your password manager. Without it, nobody can read the projects' secrets, also not in a backup.
APP_NAME=StacShip
APP_ENV=production
APP_DEBUG=false
APP_KEY=base64:$(openssl rand -base64 32)
APP_URL=https://$domain
DATABASE_URL=postgres://stacship:$(openssl rand -hex 24)@127.0.0.1:5432/stacship

# Who gets an email when something is wrong with this server, and the address of an outside service that is called every
# minute while all is well, such as https://hc-ping.com/... Without the second one, nobody hears of it when the whole server
# is gone.
SERVER_EMAIL=$email
SERVER_PING_URL=
# Whoever sends this as a bearer token can read https://$domain/metrics.
METRICS_TOKEN=$(openssl rand -hex 24)

# How emails go out: \`smtp\` through any mail server, \`resend\` with a key from resend.com, or \`log\`, which only writes them
# down. After setting it: stacship-server restart, and stacship-server emails:test $email
MAIL_MAILER=log
MAIL_FROM_ADDRESS=stacship@$domain
MAIL_FROM_NAME=StacShip
SMTP_HOST=
SMTP_USERNAME=
SMTP_PASSWORD=
# \`starttls\` uses port 587, and \`tls\` 465. SMTP_PORT is for another one.
SMTP_ENCRYPTION=starttls
SMTP_PORT=
RESEND_API_KEY=

# Where files and the daily copies of projects go: Cloudflare R2, Amazon S3 or another S3 storage. After setting it, run once:
# stacship-server storage:prepare
AWS_ENDPOINT=
AWS_ACCESS_KEY_ID=
AWS_SECRET_ACCESS_KEY=
AWS_DEFAULT_REGION=auto
AWS_BUCKET=
BACKUP_BUCKET=

# New accounts in 24 hours. With 0, only people whom a team or you invited: stacship-server accounts:invite ada@example.com
# Empty: as many as come.
SIGN_UPS_A_DAY=0
# From where the dashboard can be opened: \`everyone\`, addresses and networks with commas (203.0.113.7,10.0.0.0/8), \`local\`
# for only this server itself, through a tunnel of SSH, or \`off\`. The API for apps works from everywhere.
DASHBOARD_ACCESS=everyone
# Where answers to emails of this server go. Empty: nowhere.
CONTACT_EMAIL=
$(cat server/edition.env 2>/dev/null || true)

# Other ports that can be reached from outside, for your own sites in /etc/caddy/sites, such as 8443. After a change, run
# deploy/setup.sh again.
FIREWALL_PORTS=

# Better left as they are.
LOG_CHANNEL=stderr
LOG_FORMAT=json
LOG_LEVEL=info
SERVER_HOST=127.0.0.1
SERVER_SHUTDOWN_TIMEOUT=15
TRUSTED_PROXIES=127.0.0.1
SERVER_STATE=$state/server
SERVER_BACKUP_SIGN=/var/lib/stacship-backup/last
SESSION_DRIVER=database
CACHE_STORE=database
QUEUE_CONNECTION=database
FILESYSTEM_DISK=local
BROADCAST_CONNECTION=log
ENV
  fi
  chown root:$service_user $settings
  chmod 640 $settings
  domain=$(setting APP_URL | sed 's|^https*://||; s|/.*||')
  local url password
  url=$(setting DATABASE_URL)
  password=$(echo "$url" | sed -n 's|^postgres://stacship:\([^@]*\)@127.0.0.1:.*|\1|p')
  # Someone may use a Postgres elsewhere.
  [ -n "$password" ] || return 0
  # Through the input, so that no list of processes shows it.
  runuser -u postgres -- psql -X -q -v ON_ERROR_STOP=1 -d postgres <<SQL
SELECT 'CREATE ROLE stacship' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'stacship') \\gexec
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
ALTER ROLE stacship WITH LOGIN SUPERUSER PASSWORD '$password';
SELECT 'CREATE DATABASE stacship OWNER stacship' WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = 'stacship') \\gexec
SQL
}

unit() { # name, description, command, more lines for [Service], folder of the version
  local folder=${5:-$root/current}
  write "/etc/systemd/system/$1.service" 644 root:root <<UNIT && units_changed="$units_changed $1"
# Written by StacShip's deploy/setup.sh. Your own changes go into: systemctl edit $1
[Unit]
Description=$2
After=network-online.target postgresql.service
Wants=network-online.target
ConditionPathExists=$folder/app
# Never give up, for example while Postgres is away.
StartLimitIntervalSec=0

[Service]
User=$service_user
WorkingDirectory=$folder
ExecStart=$folder/app $3
# Otherwise Linux joins memory into blocks of 2 MB, also where only 4 KB of one are used. A process then grows by 40 MB on its own.
Environment=MIMALLOC_ALLOW_THP=0
$4
# It may write to its own folder and nowhere else.
ProtectSystem=strict
ReadWritePaths=$state
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
NoNewPrivileges=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
SystemCallArchitectures=native
CapabilityBoundingSet=
UMask=0077

[Install]
WantedBy=multi-user.target
UNIT
}

make_services() {
  local always='Restart=always
RestartSec=1
LimitNOFILE=65536
# Far above the 100 MB it should need. Better one of them starts again than that Linux picks Postgres.
MemoryMax=1G'
  unit stacship-web@ "StacShip: web server on port %i" "serve --quiet" "$always
Environment=SERVER_PORT=%i
TimeoutStopSec=25" "$root/web-%i" || true
  unit stacship-jobs "StacShip: jobs, schedules, emails and the watchdog" "queue:work --queue=default --quiet" "$always
TimeoutStopSec=30" || true
  unit stacship-agents "StacShip: agents" "queue:work --queue=agents,runs --concurrency=12 --quiet" "$always
# Compiling an agent takes much memory for a moment. This gives it back to Linux at once.
Environment=MIMALLOC_PURGE_DELAY=0
TimeoutStopSec=30" || true
  unit stacship-scheduler "StacShip: daily and hourly work, such as copies of projects" "schedule:work --quiet" "$always
TimeoutStopSec=30" || true
  # Not part of the scheduler, because it also notices when that one is gone.
  unit stacship-check "StacShip: is everything well?" server:check "Type=oneshot
TimeoutStartSec=50
# Only what it finds, not that it started and ended.
SyslogLevel=notice
LogLevelMax=notice" || true
  write /etc/systemd/system/stacship-check.timer 644 root:root <<UNIT && units_changed="$units_changed timer"
# Written by StacShip's deploy/setup.sh.
[Unit]
Description=When StacShip looks whether everything is well

[Timer]
OnCalendar=*-*-* *:*:30
AccuracySec=5s

[Install]
WantedBy=timers.target
UNIT
  write /usr/local/bin/stacship-server 755 root:root <<SCRIPT || true
#!/bin/sh
# Runs a command of StacShip on this server, such as: stacship-server teams:suspend acme --why "…"
cd $root/current || exit 1
[ "\$(id -u)" = 0 ] || exec sudo "\$0" "\$@"
case "\${1:-}" in
  # Reads the settings again, without a visitor noticing.
  restart) exec deploy/server/release.sh --again ;;
  # Gets the newest version. With --check it only looks, and --back goes back to the one before.
  update) shift; exec deploy/install.sh --update "\$@" ;;
esac
exec runuser -u $service_user -- ./app "\$@"
SCRIPT
  # Emails, stops and mistakes for a month, but never more than a gigabyte.
  install -d /etc/systemd/journald.conf.d
  write /etc/systemd/journald.conf.d/stacship.conf 644 root:root <<CONF && systemctl restart systemd-journald
# Written by StacShip's deploy/setup.sh.
[Journal]
Storage=persistent
SystemMaxUse=1G
MaxRetentionSec=30day
CONF
  [ -z "$units_changed" ] || systemctl daemon-reload
  # shellcheck disable=SC2086
  systemctl enable --quiet $workers stacship-check.timer
}

make_firewall() {
  local ports more tailscale=''
  # Without its port, devices of a Tailscale network could only get here through Tailscale's own servers, which is slower.
  if [ -f /etc/default/tailscaled ]; then
    tailscale=$(sed -n 's/^PORT="\{0,1\}\([0-9]\{1,5\}\)"\{0,1\}$/, \1/p' /etc/default/tailscaled | tail -1)
  fi
  # From the settings, from what listens now, and from this very connection. With one missing, nobody could get in any more.
  ports=$({
    sshd -T 2>/dev/null | awk '$1 == "port" { print $2 }'
    ss -Hltnp 2>/dev/null | awk '/"sshd"/ { sub(/.*:/, "", $4); print $4 }'
    echo "${SSH_CONNECTION:-}" | awk '{ print $4 }'
  } | grep -E '^[0-9]+$' | sort -un | paste -sd, - || true)
  more=$(setting FIREWALL_PORTS | grep -oE '[0-9]{1,5}' | paste -sd, - || true)
  write /etc/stacship/firewall.nft 600 root:root <<NFT || true
# Written by StacShip's deploy/setup.sh. Only what is listed here can be reached from outside. A table of its own, so rules of
# others stay as they are.
add table inet stacship
delete table inet stacship
table inet stacship {
  chain input {
    type filter hook input priority filter; policy drop;
    ct state established,related accept
    ct state invalid drop
    iif lo accept
    meta l4proto { icmp, ipv6-icmp } accept
    udp dport { 68, 546 } accept
    tcp dport { ${ports:-22}, 80, 443${more:+, $more} } accept
    udp dport { 443${tailscale:-} } accept
  }
}
NFT
  write /etc/systemd/system/stacship-firewall.service 644 root:root <<'UNIT' && systemctl daemon-reload
# Written by StacShip's deploy/setup.sh.
[Unit]
Description=StacShip: only SSH, HTTP and HTTPS can be reached from outside
Before=network-pre.target
Wants=network-pre.target
DefaultDependencies=no
After=local-fs.target
Conflicts=shutdown.target
Before=shutdown.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f /etc/stacship/firewall.nft
ExecReload=/usr/sbin/nft -f /etc/stacship/firewall.nft
ExecStop=/usr/sbin/nft delete table inet stacship

[Install]
WantedBy=multi-user.target
UNIT
  nft -c -f /etc/stacship/firewall.nft || fail "the firewall's rules are wrong"
  systemctl enable --quiet stacship-firewall
  systemctl reload-or-restart stacship-firewall
}

# An address in a Tailscale network, which nobody else can reach. Only Tailscale can get a certificate for it.
allow_tailscale_certificate() {
  [[ "$domain" == *.ts.net ]] || return 0
  [ -f /etc/default/tailscaled ] || fail "$domain needs Tailscale on this server"
  grep -q '^TS_PERMIT_CERT_UID=' /etc/default/tailscaled && return 0
  say "Letting Caddy get its certificate from Tailscale"
  echo 'TS_PERMIT_CERT_UID=caddy' >>/etc/default/tailscaled
  systemctl restart tailscaled
}

make_https() {
  allow_tailscale_certificate
  install -d /etc/caddy /etc/caddy/stacship
  if [ -f /etc/caddy/Caddyfile ] && ! grep -q "Written by StacShip" /etc/caddy/Caddyfile; then
    mv /etc/caddy/Caddyfile /etc/caddy/Caddyfile.before-stacship
  fi
  write /etc/caddy/Caddyfile 644 root:root <<CADDY || return 0
# Written by StacShip's deploy/setup.sh. Your own sites go into /etc/caddy/sites/*.caddy
{
	$(setting SERVER_EMAIL | sed -n 's/^\([^, ]*@[^, ]*\).*/email \1/p')
	servers {
		timeouts {
			read_header 10s
		}
	}
	# Its log only has mistakes, and nothing about who sent the request.
	log {
		format filter {
			request>remote_ip delete
			request>remote_port delete
			request>client_ip delete
			request>headers delete
		}
	}
	import /etc/caddy/stacship-global*.caddy
}
(stacship_at) {
	reverse_proxy 127.0.0.1:{args[0]} {
		# If StacShip ends and starts again, requests wait here instead of failing.
		lb_try_duration 40s
		lb_try_interval 100ms
		transport http {
			dial_timeout 2s
			# Less than StacShip's own 75 seconds, so that it never closes a connection that is about to be used.
			keepalive 30s
		}
	}
}
(stacship) {
	# deploy/server/release.sh makes and removes this file to choose where the version in use is.
	@second file {
		root $(dirname $second)
		try_files $(basename $second)
	}
	handle @second {
		import stacship_at 8001
	}
	handle {
		import stacship_at 8000
	}
}
$domain {
	encode zstd gzip
	header Strict-Transport-Security "max-age=31536000"
	import stacship
	handle_errors 502 503 504 {
		header Retry-After 5
		header Content-Type application/json
		respond \`{"error":{"code":"server_error","message":"StacShip doesn't answer right now.","fix":"Try again in a few seconds."}}\` 503
	}
}
# For whoever comes through a tunnel of SSH, with DASHBOARD_ACCESS=local. It goes through the site above, so StacShip sees this
# server as the visitor.
http://localhost:8002 {
	bind 127.0.0.1 ::1
	reverse_proxy https://127.0.0.1:443 {
		header_up Host $domain
		# Where StacShip sends the browser next is in the tunnel, too.
		header_down Location "^https://${domain//./\\.}(/.*)?\$" "http://localhost:8002\$1"
		header_down X-Inertia-Location "^https://${domain//./\\.}(/.*)?\$" "http://localhost:8002\$1"
		transport http {
			tls_server_name $domain
			# Its other end is this same program.
			tls_insecure_skip_verify
		}
	}
}
import /etc/caddy/sites/*.caddy
CADDY
  caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null 2>&1 || fail "the settings of Caddy are wrong. See: caddy validate --config /etc/caddy/Caddyfile"
  systemctl enable --quiet caddy
  systemctl reload-or-restart caddy
}

install_programs
prepare_postgres
make_settings
make_services
make_firewall
make_https
if [ -n "$units_changed" ] && [ -e $root/current ]; then
  say "Starting StacShip's services again, because they changed"
  server/release.sh --again
fi
if [ -f /etc/stacship/backup.env ]; then
  say "Setting up the backup of the whole server"
  backup/setup.sh
fi
# install.sh goes on, and says the rest itself.
[ -z "${STACSHIP_INSTALLS:-}" ] || exit 0
echo
echo "This server is ready for $domain."
[ -e $root/current ] || echo "StacShip itself is still missing. On your own computer, run: deploy/ship.sh <this server>"
if [ ! -f /etc/stacship/backup.env ]; then
  echo "It has no backup yet. Copy deploy/backup/settings.example to /etc/stacship/backup.env, fill it in, and run this again."
fi
echo "Look at $settings, and keep a copy of APP_KEY in your password manager."
