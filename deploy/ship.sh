#!/usr/bin/env bash
# Send this version of StacShip to a server that deploy/setup.sh has prepared, and put it in place there. Visitors notice
# nothing: their requests wait for a moment. If the new version doesn't work, the old one stays or comes back.
#
# Usage: deploy/ship.sh <server>            such as root@203.0.113.7, or a name from ~/.ssh/config
#        deploy/ship.sh <server> --back     go back to the version before
#
# Building for Linux on a Mac needs Zig and cargo-zigbuild. SSH_CONFIG chooses another file than ~/.ssh/config, and PROGRAMS a
# folder with programs that are built already.
set -euo pipefail
cd "$(dirname "$0")/.."
# The service on the server isn't root, and has to be able to read what this sends.
umask 022
fail() { echo "error: $1" >&2; exit 1; }
server=${1:-} what=${2:-}
[ -n "$server" ] || fail "to which server? For example: deploy/ship.sh root@203.0.113.7"
# One connection for everything. Its address has to be short.
folder=$(mktemp -d /tmp/stacship-ship.XXXXXX)
connection=(-o ControlMaster=auto -o "ControlPath=$folder/ssh" -o ControlPersist=60 ${SSH_CONFIG:+-F "$SSH_CONFIG"})
clean_up() {
  ssh "${connection[@]}" -O exit "$server" 2>/dev/null || true
  rm -rf "/tmp/stacship-ship.${folder##*.}"
}
trap clean_up EXIT
there() { ssh "${connection[@]}" "$server" "$@"; }
sudo=$(there 'id -u') || fail "$server can't be reached"
[ "$sudo" = 0 ] && sudo='' || sudo='sudo'
if [ "$what" = --back ]; then
  there "$sudo /opt/stacship/current/deploy/server/release.sh --back"
  exit
fi
[ -z "$what" ] || fail "what is $what?"

processor=$(there 'uname -m')
case $processor in aarch64 | x86_64) ;; *) fail "StacShip doesn't run on $processor" ;; esac
if [ -z "${PROGRAMS:-}" ]; then
  echo "- Building"
  (cd app && bun --bun run build >"$folder/pages" 2>&1) || { tail -20 "$folder/pages" >&2; fail "the pages couldn't be built"; }
  if [ "$(uname -s)-$(uname -m)" = "Linux-$processor" ]; then
    cargo build --release -p app --bin app
    PROGRAMS=target/release
  else
    # Runs on every Linux since Ubuntu 24.04 and Debian 12.
    cargo zigbuild --release -p app --bin app --target "$processor-unknown-linux-gnu.2.36"
    PROGRAMS=target/$processor-unknown-linux-gnu/release
  fi
fi

name=$(date -u +%Y%m%d-%H%M%S)
if changed=$(git rev-parse --short HEAD 2>/dev/null); then name=$name-$changed; fi
echo "- Sending $name"
deploy/package.sh "$PROGRAMS" "$folder/$name"
# Without what only a Mac knows about files.
COPYFILE_DISABLE=1 tar --no-xattrs -C "$folder" -czf - "$name" |
  there "$sudo mkdir -p /opt/stacship/releases && $sudo tar -C /opt/stacship/releases --no-same-owner -xzf -"
there "$sudo /opt/stacship/releases/$name/deploy/server/release.sh $name"
