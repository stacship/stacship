#!/usr/bin/env bash
# Install StacShip on an empty Ubuntu with the one command from the README, make the first account and invite someone with links
# alone, close the dashboard, and update while an app writes rows. Runs on this Mac with a new machine of Lima, which it
# deletes at the end. The programs come from this computer, and Postgres, Caddy and the rest from the internet (about 100 MB,
# and Garage).
#
# Needs both programs for Linux: cargo zigbuild --release -p app -p stacship-cli --bins --target aarch64-unknown-linux-gnu.2.36
# Usage: scripts/install-test.sh [image of Ubuntu, otherwise the one of the machine `stacship`]
# Takes about 4 minutes, most of it for a new machine and its packages.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD machine=stacship-install-$$ port=$((20000 + $$ % 10000))
processor=$(uname -m | sed 's/arm64/aarch64/')
programs=${PROGRAMS:-$root/target/$processor-unknown-linux-gnu/release}
[ -x "$programs/app" ] && [ -x "$programs/stacship" ] || { echo "Build the programs for Linux first. See the top of this script." >&2; exit 1; }
[ -d app/public/build ] || { echo "Build the pages first: cd app && bun --bun run build" >&2; exit 1; }
work=$(mktemp -d /private/tmp/stacship-install.XXXXXX)
server=
clean_up() {
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  [ -n "${KEEP:-}" ] || limactl delete -f "$machine" >/dev/null 2>&1 || true
  rm -rf "${work:?}"
}
trap clean_up EXIT
trap 'exit 1' INT TERM
fail() { echo "FAILED: $1" >&2; tail -40 "$work/out" >&2 || true; exit 1; }
inside() { limactl shell --workdir / "$machine" sudo STACSHIP_RELEASES="http://host.lima.internal:$port" bash /opt/install-test/install-test-inside.sh "$@"; }

# Releases, as GitHub has them.
publish() { # version, what else happens to the program
  local file=stacship-server-$1-$processor folder=$work/releases/download/v$1
  mkdir -p "$folder" "$work/releases/latest"
  deploy/package.sh "$programs" "$work/pack/$file"
  echo "$1" >"$work/pack/$file/VERSION"
  if [ "${2:-}" = broken ]; then printf '#!/bin/sh\nexit 1\n' >"$work/pack/$file/app"; fi
  COPYFILE_DISABLE=1 tar --no-xattrs -C "$work/pack" -czf "$folder/$file.tar.gz" "$file"
  cp deploy/install.sh "$folder/"
  (cd "$folder" && shasum -a 256 -- *.tar.gz install.sh >SHA256SUMS)
  if [ "${2:-}" = changed ]; then echo more >>"$folder/$file.tar.gz"; fi
  rm -rf "$work/releases/latest/download" "${work:?}/pack"
  cp -R "$folder" "$work/releases/latest/download"
}
publish 0.1.0
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$work/releases" >/dev/null 2>&1 &
server=$!

if [ -n "${1:-}" ]; then
  printf 'images:\n- location: "%s"\n  arch: "%s"\n' "$1" "$processor" >"$work/lima.yaml"
else
  sed -n '/^images:/,/digest/p' ~/.lima/stacship/lima.yaml >"$work/lima.yaml"
fi
printf 'cpus: 2\nmemory: 4GiB\ndisk: 20GiB\nvmType: vz\nmounts: []\ncontainerd: {system: false, user: false}\n' >>"$work/lima.yaml"
limactl start --tty=false --name="$machine" "$work/lima.yaml" >"$work/out" 2>&1 || fail "a new machine"

# Nobody gives a certificate to a name that only exists here, so Caddy signs it with this one.
(
  cd "$work"
  openssl req -x509 -newkey rsa:2048 -nodes -keyout authority.key -out authority.crt -days 30 -subj "/CN=Install test" \
    -addext basicConstraints=critical,CA:TRUE,pathlen:1 -addext keyUsage=critical,keyCertSign,cRLSign
) >/dev/null 2>&1
COPYFILE_DISABLE=1 tar --no-xattrs -cf - -C "$work" authority.key authority.crt -C "$root/scripts" install-test-inside.sh -C "$programs" stacship |
  limactl shell --workdir / "$machine" sh -c 'sudo install -d -o $(id -u) /opt/install-test && tar -xf - -C /opt/install-test 2>/dev/null'

inside prepare
inside installs
inside accounts
inside use
inside dashboard_access
inside nothing_new
publish 0.1.1 changed
inside refuses_what_was_changed
publish 0.1.1
inside updates
publish 0.1.2 broken
inside stays_with_what_works
echo "PASSED"
