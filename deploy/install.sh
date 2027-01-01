#!/usr/bin/env bash
# Install StacShip on an empty Ubuntu server, or bring it to the newest version.
#
#   curl -fsSL https://github.com/stacship/stacship/releases/latest/download/install.sh |
#     sudo bash -s -- stacship.example.com ada@example.com
#
# The first is a domain that leads to this server, the second your address, for the first account and when something is wrong.
#
#   --files here    files and backups stay on this server, with Garage. Otherwise it asks, or takes this without a terminal
#   --files s3      in Cloudflare R2, Amazon S3 or another S3 storage. You fill in its keys afterwards
#   --version 0.1.0 another version than the newest
#   --prepare       only prepare the server and start nothing, to bring back a lost one from its backup
#   --anyway        also on a server that already does something else, or whose domain leads nowhere yet
#
# Later, on the server: stacship-server update. It keeps data and settings, and visitors notice nothing.
#
# STACSHIP_RELEASES is another place with releases, such as your own changed version.
set -euo pipefail

root=/opt/stacship
settings=/etc/stacship/stacship.env
releases=${STACSHIP_RELEASES:-https://github.com/stacship/stacship/releases}
work=''
fail() { echo "error: $1" >&2; exit 1; }
say() { echo "- $1"; }

check_server() {
  [ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo"
  [ "$(uname -s)" = Linux ] && [ -d /run/systemd/system ] || fail "this needs a server with Ubuntu, not a container or another system. To try StacShip on your computer, see the README"
  . /etc/os-release
  case "$ID-${VERSION_ID%%.*}" in
    ubuntu-2[4-9] | ubuntu-[3-9][0-9]) ;;
    debian-1[3-9]) say "This was only tried with Ubuntu, and may work with Debian" ;;
    *) fail "this needs Ubuntu 24.04 or newer. This is ${PRETTY_NAME:-$ID}" ;;
  esac
  processor=$(uname -m)
  case $processor in aarch64 | x86_64) ;; *) fail "StacShip doesn't run on $processor" ;; esac
}

# StacShip changes Postgres, the firewall and who answers on the ports of websites. Other things here would stop.
check_empty() {
  local found=()
  [ ! -d /etc/postgresql ] || [ -z "$(ls -A /etc/postgresql)" ] || found+=("Postgres")
  [ -z "$(ss -Hltn '( sport = :80 or sport = :443 )' 2>/dev/null)" ] || found+=("a website (ports 80 and 443)")
  ! command -v docker >/dev/null || found+=("Docker")
  [ ${#found[@]} = 0 ] || fail "this server already has $(printf '%s, ' "${found[@]}" | sed 's/, $//'). StacShip needs a server of its own, because it sets up Postgres, HTTPS and the firewall. If nothing here is needed, run it again with --anyway"
}

check_size() {
  local memory disk
  memory=$(awk '/^MemTotal/ { print int($2 / 1024) }' /proc/meminfo)
  disk=$(df -Pm /opt | awk 'NR == 2 { print $4 }')
  [ "$disk" -ge 5000 ] || fail "only $disk MB of the disk are free. StacShip needs at least 5 GB, and room for your data"
  [ "$memory" -ge 3400 ] || say "This server has $memory MB of memory. The smallest that was tried has 4 GB"
}

fetch() { # name in the release, file
  curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$releases/$1" || return 1
}

# Loads the version and compares it with its checksum, then sets `version` and `name`.
load_version() { # version, or nothing for the newest
  local list file
  command -v curl >/dev/null || { apt-get update -q >/dev/null && apt-get install -yq curl ca-certificates >/dev/null; }
  work=$(mktemp -d /var/tmp/stacship.XXXXXX)
  trap 'rm -rf "${work:?}"' EXIT
  if [ -n "$1" ]; then list=download/v$1/SHA256SUMS; else list=latest/download/SHA256SUMS; fi
  fetch "$list" "$work/SHA256SUMS" || fail "$releases/$list can't be loaded. Is there such a version?"
  file=$(sed -n "s/^[0-9a-f]\{64\}  \(stacship-server-[0-9][0-9A-Za-z.-]*-$processor\.tar\.gz\)$/\1/p" "$work/SHA256SUMS" | head -1)
  [ -n "$file" ] || fail "this version has no programs for $processor"
  version=${file#stacship-server-} version=${version%-"$processor".tar.gz}
}

unpack_version() {
  local file=stacship-server-$version-$processor.tar.gz
  say "Loading StacShip $version"
  fetch "download/v$version/$file" "$work/$file" || fail "$releases/download/v$version/$file can't be loaded"
  (cd "$work" && grep -F "  $file" SHA256SUMS | sha256sum -c --quiet >/dev/null 2>&1) || fail "what was loaded isn't what the release says. Nothing was changed. Try again"
  mkdir "$work/new"
  tar -C "$work/new" --no-same-owner --strip-components=1 -xzf "$work/$file"
  [ -x "$work/new/app" ] && [ -x "$work/new/deploy/setup.sh" ] || fail "something is missing in this version"
  name=$(date -u +%Y%m%d-%H%M%S)-$version
  install -d -m 755 $root $root/releases
  chmod 755 "$work/new"
  mv "$work/new" "$root/releases/$name"
}

# Asks only when someone is there. The script itself may come through the input, so this reads the terminal.
choose_files() {
  [ -z "$files" ] || return 0
  # The settings of an earlier attempt or a lost server say it already.
  if [ -n "$(sed -n 's/^AWS_BUCKET=//p' $settings 2>/dev/null)" ]; then files=s3; return 0; fi
  files=here
  { : </dev/tty; } 2>/dev/null || return 0
  local answer
  {
    echo
    echo "Where do the files of your apps and the backups go?"
    echo "  1  On this server. Works at once, but one broken disk takes everything"
    echo "  2  In an S3 storage, such as Cloudflare R2 or Amazon S3. You fill in its keys afterwards"
  } >/dev/tty
  read -r -p "1 or 2? [1] " answer </dev/tty 2>/dev/tty || true
  case "$answer" in 2) files=s3 ;; '' | 1) ;; *) fail "1 or 2, not $answer" ;; esac
}

set_up() {
  local domain=$1 email=$2 here before file
  if [ -n "$prepare" ]; then files=s3; fi
  [[ "$domain" =~ ^[a-z0-9.-]+\.[a-z0-9-]+$ && "$email" == *@*.* ]] || fail "say for which domain, and your address: install.sh stacship.example.com ada@example.com"
  if [ -f $settings ] && [ -e $root/current ]; then
    fail "StacShip runs here already. For a new version: stacship-server update"
  fi
  # After an attempt that failed halfway, what is here is ours.
  if [ -z "$anyway" ] && [ ! -f $settings ]; then
    check_empty
    getent ahosts "$domain" >/dev/null || fail "$domain leads nowhere yet. Let it point to this server where you got the domain (a record of type A with this server's address), wait some minutes, and run this again. Without it, there is no HTTPS"
  fi
  check_size
  # The domain of an attempt that failed, for example with a typing mistake.
  before=$(sed -n 's|^APP_URL=https*://||p' $settings 2>/dev/null || true)
  if [ -n "$before" ] && [ "$before" != "$domain" ]; then
    for file in $settings /etc/stacship/backup.env; do
      [ ! -f $file ] || sed -i "s/${before//./\\.}/$domain/g" $file
    done
  fi
  choose_files
  load_version "$wanted"
  unpack_version
  here=$root/releases/$name/deploy
  export STACSHIP_INSTALLS=yes
  "$here/setup.sh" "$domain" "$email"
  if [ -n "$prepare" ]; then
    echo
    echo "This server is prepared, and nothing runs yet. With /etc/stacship/backup.env in place, bring the databases back:"
    echo "  $here/backup/restore.sh --replace"
    echo "Then run install.sh again, without --prepare."
    return 0
  fi
  if [ "$files" = here ]; then "$here/storage/setup.sh"; fi
  "$here/server/release.sh" "$name"
  if [ "$files" = here ]; then
    /usr/local/bin/stacship-server storage:prepare >/dev/null || echo "The storage for files isn't ready. Try again with: stacship-server storage:prepare" >&2
  fi
  finish "$domain" "$email"
}

finish() {
  local until=$((SECONDS + 60)) answer=''
  # The first certificate takes a moment.
  while [ "$answer" != 200 ] && [ $SECONDS -lt $until ]; do
    answer=$(curl -s -o /dev/null -m 5 -w '%{http_code}' "https://$1/up") || sleep 1
  done
  echo
  if [ "$answer" = 200 ]; then
    echo "StacShip $version runs at https://$1"
  else
    echo "StacShip $version runs, but https://$1 doesn't answer yet. Does the domain point to this server, and are the ports 80"
    echo "and 443 open at your provider? Look with: journalctl -u caddy -n 50"
  fi
  echo
  /usr/local/bin/stacship-server accounts:invite "$2" 2>&1 || true
  echo
  echo "Next:"
  echo "- Keep a copy of APP_KEY from $settings in your password manager. Without it, no backup can be opened."
  if [ "$files" = here ]; then
    echo "- Files and backups are on this server's own disk. When it breaks, both are gone. To keep them elsewhere, see"
    echo "  https://github.com/stacship/stacship/blob/main/docs/22-backups.md"
  else
    echo "- Fill in the AWS_ settings in $settings, then run: stacship-server restart, and stacship-server storage:prepare"
    echo "- Set up the backup of this server: https://github.com/stacship/stacship/blob/main/docs/22-backups.md"
  fi
  echo "- Emails only end up in the log. Set MAIL_MAILER=smtp and the SMTP_ settings, then run: stacship-server restart, and"
  echo "  stacship-server emails:test $2"
}

update() {
  local now saved
  [ -f $settings ] && [ -e $root/current ] || fail "StacShip isn't installed here yet"
  # The releases don't have what was added to this version.
  [ ! -f $root/current/deploy/server/edition.env ] || fail "this server has a version of its own. Send it the next one with deploy/ship.sh"
  now=$(cat $root/current/VERSION 2>/dev/null || echo 0)
  load_version "$wanted"
  if [ "$version" = "$now" ]; then
    echo "StacShip $now is here already, and there is nothing newer."
    return 0
  fi
  if [ "$(printf '%s\n%s\n' "$now" "$version" | sort -V | tail -1)" != "$version" ]; then
    fail "$version is older than $now, which runs here. To go back to the version before: stacship-server update --back"
  fi
  if [ -n "$only_check" ]; then
    echo "StacShip $version can be installed. $now runs here. Update with: stacship-server update"
    return 0
  fi
  unpack_version
  saved=/var/lib/stacship-backup/settings/$(date -u +%Y%m%d-%H%M%S)
  install -d -o root -g root -m 700 /var/lib/stacship-backup/settings
  cp -a /etc/stacship "$saved"
  # The last five.
  ls -d /var/lib/stacship-backup/settings/20* | sort -r | tail -n +6 | xargs -r rm -rf
  say "The settings are saved in $saved"
  export STACSHIP_INSTALLS=yes
  "$root/releases/$name/deploy/setup.sh"
  "$root/releases/$name/deploy/server/release.sh" "$name"
  echo "What is new: https://github.com/stacship/stacship/releases/tag/v$version"
}

# Everything is in functions, and this comes last. So a script that was only loaded halfway does nothing.
main() {
  local what=install rest=()
  files='' wanted='' anyway='' prepare='' only_check='' version='' name=''
  while [ $# -gt 0 ]; do
    case "$1" in
      --update) what=update ;;
      --back) what=back ;;
      --check) only_check=yes ;;
      --files) files=${2:-} && shift; case "$files" in here | s3) ;; *) fail "--files is \`here\` or \`s3\`" ;; esac ;;
      --version) wanted=${2:-} && shift; wanted=${wanted#v} ;;
      --prepare) prepare=yes ;;
      --anyway) anyway=yes ;;
      -*) fail "what is $1? See the top of this script" ;;
      *) rest+=("$1") ;;
    esac
    shift
  done
  check_server
  # The service isn't root, and has to be able to read what this unpacks.
  umask 022
  # One at a time, also with a second window.
  exec 8>/run/stacship-install.lock
  flock -n 8 || fail "StacShip is being installed or updated right now"
  case $what in
    install) set_up "${rest[0]:-}" "${rest[1]:-}" ;;
    update) update ;;
    back) $root/current/deploy/server/release.sh --back ;;
  esac
}
main "$@"
