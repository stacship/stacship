# Read by setup.sh and restore.sh: the settings, and what pgBackRest needs to know.
version=18
cluster=main
data=/var/lib/postgresql/$version/$cluster
service=postgresql@$version-$cluster
config=/etc/pgbackrest.conf

fail() { echo "error: $1" >&2; exit 1; }
sql() { runuser -u postgres -- psql -X -Atq -v ON_ERROR_STOP=1 -d postgres -c "$1"; }
backrest() { runuser -u postgres -- pgbackrest --stanza=main "$@"; }

read_settings() { # file
  [ "$(id -u)" = 0 ] || fail "run this as root"
  [ -f "$1" ] || fail "there is no $1. Copy settings.example there and fill it in"
  chown root:root "$1"
  chmod 600 "$1"
  set -a
  # shellcheck disable=SC1090
  . "$1"
  set +a
  for name in BACKUP_S3_ENDPOINT BACKUP_S3_REGION BACKUP_S3_BUCKET BACKUP_S3_KEY BACKUP_S3_SECRET BACKUP_PASSWORD; do
    [ -n "${!name:-}" ] || fail "$name is empty in $1"
  done
  [ "${#BACKUP_PASSWORD}" -ge 32 ] || fail "BACKUP_PASSWORD is too short. Make one with: openssl rand -base64 32"
  command -v pgbackrest >/dev/null || fail "pgBackRest is missing. Run: apt install pgbackrest"
  [ -d "/etc/postgresql/$version/$cluster" ] || fail "Postgres $version is missing. Run: apt install postgresql-$version"
}

write_config() {
  local new
  new=$(mktemp "$config.XXXXXX")
  chmod 640 "$new"
  chown root:postgres "$new"
  cat >"$new" <<CONF
# Written by StacShip's deploy/backup. Change /etc/stacship/backup.env instead, and run setup.sh again.
[global]
repo1-type=s3
repo1-path=${BACKUP_PATH:-/stacship}
repo1-s3-endpoint=$BACKUP_S3_ENDPOINT
repo1-storage-port=${BACKUP_S3_PORT:-443}
repo1-storage-verify-tls=${BACKUP_S3_VERIFY:-y}
repo1-s3-uri-style=path
repo1-s3-region=$BACKUP_S3_REGION
repo1-s3-bucket=$BACKUP_S3_BUCKET
repo1-s3-key=$BACKUP_S3_KEY
repo1-s3-key-secret=$BACKUP_S3_SECRET
repo1-cipher-type=aes-256-cbc
repo1-cipher-pass=$BACKUP_PASSWORD
# Small files together, and only the parts of large ones that changed.
repo1-bundle=y
repo1-block=y
# Each week has a full copy. With two of them, one can go back at least a week, to any second.
repo1-retention-full=2
compress-type=zst
process-max=2
start-fast=y
# Without this, a storage that doesn't answer for long would fill the disk with what waits, and stop everything.
archive-async=y
archive-push-queue-max=${BACKUP_QUEUE_MAX:-20GB}
spool-path=/var/spool/pgbackrest
log-level-console=warn
[main]
pg1-path=$data
CONF
  mv "$new" "$config"
  install -d -o postgres -g postgres -m 750 /var/spool/pgbackrest /var/log/pgbackrest
}

write_postgres_settings() {
  local file=/etc/postgresql/$version/$cluster/conf.d/stacship-backup.conf
  install -d -o postgres -g postgres "$(dirname "$file")"
  # Ubuntu's own Postgres reads this folder, but not every way of making one sets that.
  grep -q "^include_dir = 'conf.d'" "/etc/postgresql/$version/$cluster/postgresql.conf" ||
    echo "include_dir = 'conf.d'" >>"/etc/postgresql/$version/$cluster/postgresql.conf"
  cat >"$file" <<'CONF'
# Written by StacShip's deploy/backup. Everything that Postgres does is sent away at least once a minute.
archive_mode = on
archive_command = 'pgbackrest --stanza=main archive-push %p'
archive_timeout = 60
wal_compression = zstd
CONF
  chown postgres:postgres "$file"
}

# Say that there is a copy as of now.
sign() { install -D -m 644 /dev/null /var/lib/stacship-backup/last; }

write_timers() {
  cat >/etc/systemd/system/stacship-backup@.service <<'UNIT'
[Unit]
Description=Copy of the whole Postgres server (%i)
After=network-online.target

[Service]
Type=oneshot
User=postgres
ExecStart=/usr/bin/pgbackrest --stanza=main --type=%i backup
# StacShip's own check looks at it, and writes to you when it's too old.
ExecStartPost=+/usr/bin/install -D -m 644 /dev/null /var/lib/stacship-backup/last
# People go first.
Nice=10
IOSchedulingClass=idle
UNIT
  local kind days
  for kind in full diff; do
    case $kind in full) days=Sun ;; diff) days=Mon..Sat ;; esac
    cat >"/etc/systemd/system/stacship-backup-$kind.timer" <<UNIT
[Unit]
Description=When the whole Postgres server is copied ($kind)

[Timer]
OnCalendar=$days 02:17 UTC
# One that was missed while the server was off is made afterwards.
Persistent=true
Unit=stacship-backup@$kind.service

[Install]
WantedBy=timers.target
UNIT
  done
  systemctl daemon-reload
  systemctl enable --now --quiet stacship-backup-full.timer stacship-backup-diff.timer
}
