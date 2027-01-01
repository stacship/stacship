#!/usr/bin/env bash
# Try deploy/setup.sh and deploy/ship.sh on a real Ubuntu machine: prepare it twice, send StacShip while 200 people watch and
# rows are written, send three versions that don't work, go back, and try the firewall, the limit on memory and the checks.
# Runs on this Mac and uses the Linux machine `stacship` of Lima, which it starts and stops. Postgres there is emptied.
#
# Needs both programs for Linux: cargo zigbuild --release -p app -p stacship-cli --bins --target aarch64-unknown-linux-gnu.2.36
# Takes about 100 seconds.
set -euo pipefail
cd "$(dirname "$0")/.."
machine=${MACHINE:-stacship}
programs=${PROGRAMS:-target/$(uname -m | sed 's/arm64/aarch64/')-unknown-linux-gnu/release}
[ -x "$programs/app" ] && [ -x "$programs/stacship" ] || { echo "Build the programs for Linux first. See the top of this script." >&2; exit 1; }
[ -d app/public/build ] || { echo "Build the pages first: cd app && bun --bun run build" >&2; exit 1; }
work=$(mktemp -d)
was=$(limactl list "$machine" --format '{{.Status}}')
inside() { limactl shell --workdir / "$machine" sudo bash /opt/server-test/scripts/server-test-inside.sh "$@"; }
clean_up() {
  inside clean_up || true
  limactl shell --workdir / "$machine" sudo rm -rf /opt/server-test
  [ "$was" = Running ] || limactl stop "$machine" >/dev/null 2>&1 || true
  rm -rf "${work:?}"
}
trap clean_up EXIT
trap 'exit 1' INT TERM
fail() { echo "FAILED: $1" >&2; tail -30 "$work/out" >&2 || true; exit 1; }
[ "$was" = Running ] || limactl start --tty=false "$machine" >/dev/null 2>&1
COPYFILE_DISABLE=1 tar --no-xattrs -cf - deploy scripts/server-test-inside.sh scripts/edition.sh -C "$programs" stacship |
  limactl shell --workdir / "$machine" sh -c 'sudo rm -rf /opt/server-test && sudo install -d -o $(id -u) /opt/server-test && tar -xf - -C /opt/server-test 2>/dev/null'
SSH_CONFIG=$(limactl list "$machine" --format '{{.SSHConfigFile}}')
export SSH_CONFIG
ship() { PROGRAMS=$1 deploy/ship.sh "lima-$machine" >"$work/out" 2>&1; }
broken() { # what it does
  mkdir -p "$work/broken"
  printf '#!/bin/sh\n%s\nexec /usr/local/lib/stacship-good "$@"\n' "$1" >"$work/broken/app"
  chmod +x "$work/broken/app"
}

inside prepare
ship "$programs" || fail "the first version"
grep "runs since" "$work/out"
inside first_version

inside start_load
ship "$programs" || fail "the second version"
grep "runs since" "$work/out"
inside same_or_new new
broken 'exit 1'
ship "$work/broken" && fail "a version that doesn't run at all was taken"
grep -q "doesn't run on this server at all" "$work/out" || fail "why the first broken version isn't taken"
broken '[ "$1" != serve ] || exit 1'
ship "$work/broken" && fail "a version that doesn't answer was taken"
grep -q "no visitor noticed" "$work/out" || fail "why the second broken version isn't taken"
inside same_or_new same
broken '[ "$1" != queue:work ] || exit 1'
ship "$work/broken" && fail "a version without workers was taken"
grep -q "the old ones are back" "$work/out" || fail "why the third broken version isn't taken"
inside same_or_new same
deploy/ship.sh "lima-$machine" --back >"$work/out" 2>&1 || fail "going back"
inside same_or_new new
inside stop_load
inside others
# As when the provider restarts the machine.
limactl stop "$machine" >/dev/null 2>&1
limactl start --tty=false "$machine" >/dev/null 2>&1
inside after_restart
echo "PASSED"
