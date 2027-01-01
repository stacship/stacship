#!/bin/sh
# Install the command `stacship` on a Mac or on Linux, or bring it to the newest version:
#
#   curl -fsSL https://github.com/stacship/stacship/releases/latest/download/cli.sh | sh
#
# It goes to ~/.local/bin and needs no administrator. In front of `sh`, these change what it does:
#
#   STACSHIP_BIN=/usr/local/bin   another folder
#   STACSHIP_VERSION=0.1.0        another version than the newest
#   STACSHIP_RELEASES=https://…   another place with releases, such as your own changed version
set -eu

releases=${STACSHIP_RELEASES:-https://github.com/stacship/stacship/releases}
work=''
fail() { echo "error: $1" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

fetch() { # name in the release, file
  # Without --retry: with it, the curl of macOS 27 says that all went well when nothing could be loaded.
  if has curl; then curl -fsSL --connect-timeout 15 -o "$2" "$releases/$1"
  elif has wget; then wget -q -O "$2" "$releases/$1"
  else fail "this needs curl or wget"; fi
}

sum() {
  if has sha256sum; then sha256sum "$1"; elif has shasum; then shasum -a 256 "$1"; else fail "this needs sha256sum or shasum"; fi | cut -d' ' -f1
}

find_system() {
  case "$(uname -s)" in
    Darwin) system=macos ;;
    Linux) system=linux ;;
    *) fail "there is a program for macOS and Linux. On Windows, use it inside WSL" ;;
  esac
  case "$(uname -m)" in
    arm64 | aarch64) processor=aarch64 ;;
    x86_64 | amd64) processor=x86_64 ;;
    *) fail "there is no program for $(uname -m)" ;;
  esac
  # A shell for Intel on a Mac with Apple's own processor.
  if [ "$system" = macos ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then processor=aarch64; fi
}

# What the shell reads when it starts, to find the folder from now on.
say_how_to_find_it() {
  echo
  echo "Your shell doesn't look in $bin yet. Run this once, then open a new terminal:"
  case "${SHELL:-}" in
    */fish) echo "  fish_add_path $bin" ;;
    */zsh) echo "  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.zshrc" ;;
    */bash) echo "  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.bashrc" ;;
    *) echo "  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.profile" ;;
  esac
}

# Everything is in functions, and this comes last. So a script that was only loaded halfway does nothing.
main() {
  bin=${STACSHIP_BIN:-${HOME:?has to be set}/.local/bin}
  find_system
  work=$(mktemp -d)
  trap 'rm -r "$work"' EXIT
  trap 'exit 1' INT TERM
  if [ -n "${STACSHIP_VERSION:-}" ]; then list=download/v${STACSHIP_VERSION#v}/SHA256SUMS; else list=latest/download/SHA256SUMS; fi
  fetch "$list" "$work/SHA256SUMS" || fail "$releases/$list can't be loaded. Is there such a version?"
  file=$(sed -n "s/^[0-9a-f]\{64\}  \(stacship-[0-9][0-9A-Za-z.-]*-$system-$processor\.tar\.gz\)$/\1/p" "$work/SHA256SUMS" | head -n 1)
  [ -n "$file" ] || fail "this version has no program for $system on $processor"
  version=${file#stacship-} version=${version%"-$system-$processor.tar.gz"}

  fetch "download/v$version/$file" "$work/$file" || fail "$releases/download/v$version/$file can't be loaded"
  grep -qxF "$(sum "$work/$file")  $file" "$work/SHA256SUMS" || fail "what was loaded isn't what the release says. Nothing was changed. Try again"
  tar -C "$work" -xzf "$work/$file"
  "$work/stacship" --version >/dev/null 2>&1 || fail "the program doesn't run on this computer. Nothing was changed. Please report it: https://github.com/stacship/stacship/issues"

  mkdir -p "$bin" 2>/dev/null && [ -w "$bin" ] || fail "$bin can't be written to. Choose another folder with STACSHIP_BIN"
  # In one go, so that a command that runs right now isn't disturbed.
  cp "$work/stacship" "$bin/.stacship.new"
  chmod 755 "$bin/.stacship.new"
  mv -f "$bin/.stacship.new" "$bin/stacship"
  echo "stacship $version is in $bin"

  found=$(command -v stacship || true)
  case ":$PATH:" in
    *":$bin:"*)
      if [ "$found" != "$bin/stacship" ]; then echo "Careful: another one comes first, $found. Remove it, or this one is never used."; fi
      ;;
    *) say_how_to_find_it ;;
  esac
  echo
  echo "Next: stacship login stacship.example.com, with the address of your server. On this computer: stacship login http://localhost:8080"
}
main
