#!/usr/bin/env bash
# Try deploy/cli.sh, the installer for the command: on this computer, and on Ubuntu and Alpine in the Linux machine `stacship` of
# Lima, unless MACHINE= is empty. Everything goes to folders of this test, never to the real ~/.local/bin.
#
# Needs the command for this computer: cargo build --release -p stacship-cli
# and for Linux: cargo zigbuild --release -p stacship-cli --target aarch64-unknown-linux-musl
# Takes about 15 seconds.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD machine=${MACHINE-stacship} port=8033
processor=$(uname -m | sed 's/arm64/aarch64/')
system=$(uname -s | sed 's/Darwin/macos/; s/Linux/linux/')
here=${COMMAND:-$root/target/release/stacship}
linux=${LINUX_COMMAND:-$root/target/$processor-unknown-linux-musl/release/stacship}
work=$(mktemp -d)
server=
clean_up() { [ -z "$server" ] || kill "$server" 2>/dev/null || true; rm -r "$work"; }
trap clean_up EXIT
trap 'exit 1' INT TERM

pack() { # version, system, program
  local folder=$work/releases/download/v$1
  mkdir -p "$folder" "$work/pack"
  # Each version says its own number, so that the test sees which one is there.
  if [ "$1" = 0.0.1 ]; then cp "$3" "$work/pack/stacship"; else printf '#!/bin/sh\necho "stacship %s"\n' "$1" >"$work/pack/stacship"; fi
  chmod 755 "$work/pack/stacship"
  cp LICENSE "$work/pack/" 2>/dev/null || touch "$work/pack/LICENSE"
  COPYFILE_DISABLE=1 tar $([ "$(uname -s)" != Darwin ] || echo --no-xattrs) -C "$work/pack" -czf "$folder/stacship-$1-$2-$processor.tar.gz" stacship LICENSE
}
for number in 0.0.1 0.0.2 0.0.3; do
  pack $number "$system" "$here"
  if [ "$system" != linux ] && [ -n "$machine" ]; then pack $number linux "$linux"; fi
  # A server's file is in the same list, and mustn't be taken by mistake.
  echo server >"$work/releases/download/v$number/stacship-server-$number-$processor.tar.gz"
  cp deploy/cli.sh "$work/releases/download/v$number/"
  (cd "$work/releases/download/v$number" && shasum -a 256 -- * >SHA256SUMS)
done
for file in "$work"/releases/download/v0.0.3/stacship-0*; do echo more >>"$file"; done
mkdir "$work/releases/latest"
cp -R "$work/releases/download/v0.0.1" "$work/releases/latest/download"
python3 -m http.server $port --bind 127.0.0.1 --directory "$work/releases" >/dev/null 2>&1 &
server=$!

# What runs on each system. It only uses what every shell has.
cat >"$work/try.sh" <<'TRY'
set -eu
releases=$1 port=$2
HOME=$(mktemp -d) SHELL=/bin/zsh
export HOME SHELL STACSHIP_RELEASES="$releases"
out=$HOME/out
fail() { echo "FAILED: $1" >&2; cat "$out" >&2; exit 1; }
load() { if command -v curl >/dev/null; then curl -fsSL "$1"; else wget -q -O - "$1"; fi; }
run() { load "$releases/latest/download/cli.sh" | env "$@" sh >"$out" 2>&1; } # settings
says() { grep -qF -- "$1" "$out" || fail "it doesn't say: $1"; }
until load "$releases/latest/download/SHA256SUMS" >/dev/null 2>&1; do sleep 0.2; done

run || fail "installing"
says "stacship 0.0.1 is in $HOME/.local/bin"
says ".zshrc"
"$HOME/.local/bin/stacship" --version | grep -q "^stacship [0-9]" || fail "the program doesn't run"
"$HOME/.local/bin/stacship" --help | grep -q "login \[address\]" || fail "it's another program"
# Its own certificates and names of servers, without anything of this system.
STACSHIP_HOME=$HOME "$HOME/.local/bin/stacship" login nowhere.invalid >"$out" 2>&1 && fail "it reaches nobody"
says "Couldn't reach https://nowhere.invalid"
PATH=$HOME/.local/bin:$PATH
export PATH
run STACSHIP_VERSION=v0.0.2 || fail "another version"
says "stacship 0.0.2 is in"
! grep -q "zshrc" "$out" || fail "it still explains how to find it"
run STACSHIP_VERSION=0.0.3 && fail "it takes a program that isn't what the release says"
says "Nothing was changed"
run STACSHIP_VERSION=9.9.9 && fail "it finds a version that isn't there"
says "Is there such a version?"
[ "$(stacship --version)" = "stacship 0.0.2" ] || fail "something was changed"
run STACSHIP_BIN=$HOME/other || fail "another folder"
[ -x "$HOME/other/stacship" ] || fail "it isn't in the other folder"
run PATH=$PATH:$HOME/other STACSHIP_BIN=$HOME/other || fail "two of them"
says "another one comes first, $HOME/.local/bin/stacship"
touch "$HOME/file"
run STACSHIP_BIN=$HOME/file/bin && fail "it writes into a file"
says "can't be written to"
# Half a script does nothing.
load "$releases/latest/download/cli.sh" | head -n 90 | STACSHIP_BIN=$HOME/half sh >"$out" 2>&1 || true
[ ! -e "$HOME/half" ] || fail "half a script did something"
rm -r "$HOME"
echo "$(uname -s) with $(readlink /bin/sh 2>/dev/null || echo sh): installed, updated, and refused what was changed"
TRY
sh "$work/try.sh" http://127.0.0.1:$port $port

if [ -n "$machine" ]; then
  [ "$(limactl list "$machine" --format '{{.Status}}')" = Running ] || limactl start --tty=false "$machine" >/dev/null 2>&1
  limactl shell --workdir / "$machine" sh -s http://host.lima.internal:$port $port <"$work/try.sh"
  limactl shell --workdir / "$machine" sudo systemctl start docker
  address=$(limactl shell --workdir / "$machine" getent hosts host.lima.internal | awk '{ print $1 }')
  limactl shell --workdir / "$machine" sudo docker run --rm -i --network host alpine:3.23 sh -s "http://$address:$port" $port <"$work/try.sh"
fi
echo "PASSED"
