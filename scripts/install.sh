#!/bin/sh
# Install turnwise from a GitHub release, verifying its SHA-256 checksum.
#
#   curl -fsSL https://raw.githubusercontent.com/johuniq/turnwise/main/scripts/install.sh | sh
#
# Environment:
#   TURNWISE_VERSION      tag to install (default: latest release), e.g. v0.1.0
#   TURNWISE_INSTALL_DIR  destination (default: $HOME/.local/bin)
#   TURNWISE_REPO         owner/name on GitHub (default: johuniq/turnwise)
#   TURNWISE_BASE_URL     override the download base URL (testing, mirrors)
set -eu

REPO="${TURNWISE_REPO:-johuniq/turnwise}"
INSTALL_DIR="${TURNWISE_INSTALL_DIR:-$HOME/.local/bin}"

say() { printf 'turnwise-install: %s\n' "$*"; }
die() { printf 'turnwise-install: error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

if have curl; then
  fetch() { curl -fsSL "$1" -o "$2"; }
  fetch_stdout() { curl -fsSL "$1"; }
elif have wget; then
  fetch() { wget -q "$1" -O "$2"; }
  fetch_stdout() { wget -qO- "$1"; }
else
  die "need curl or wget"
fi

if have sha256sum; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif have shasum; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  die "need sha256sum or shasum to verify the download"
fi

os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
  Linux)  os_part="unknown-linux-musl" ;;
  Darwin) os_part="apple-darwin" ;;
  *) die "unsupported OS: $os (Windows users: download the .zip from the releases page)" ;;
esac
case "$arch" in
  x86_64 | amd64)  arch_part="x86_64" ;;
  aarch64 | arm64) arch_part="aarch64" ;;
  *) die "unsupported architecture: $arch" ;;
esac
target="${arch_part}-${os_part}"

version="${TURNWISE_VERSION:-}"
if [ -z "$version" ]; then
  say "looking up the latest release of $REPO"
  version="$(fetch_stdout "https://api.github.com/repos/$REPO/releases/latest" \
    | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)"
  [ -n "$version" ] || die "could not determine the latest version; set TURNWISE_VERSION"
fi
case "$version" in v*) ;; *) version="v$version" ;; esac

asset="turnwise-${version}-${target}.tar.gz"
base="${TURNWISE_BASE_URL:-https://github.com/$REPO/releases/download/$version}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

say "downloading $asset"
fetch "$base/$asset" "$tmp/$asset" || die "download failed: $base/$asset"
fetch "$base/$asset.sha256" "$tmp/$asset.sha256" || die "checksum download failed"

expected="$(cut -d' ' -f1 "$tmp/$asset.sha256")"
actual="$(sha256 "$tmp/$asset")"
if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
  die "checksum mismatch (expected $expected, got $actual); refusing to install"
fi
say "checksum verified"

tar -xzf "$tmp/$asset" -C "$tmp"
bin="$tmp/turnwise-${version}-${target}/turnwise"
[ -f "$bin" ] || die "archive did not contain the turnwise binary"

mkdir -p "$INSTALL_DIR"
cp "$bin" "$INSTALL_DIR/turnwise.new"
chmod 755 "$INSTALL_DIR/turnwise.new"
mv "$INSTALL_DIR/turnwise.new" "$INSTALL_DIR/turnwise"
say "installed $("$INSTALL_DIR/turnwise" --version) to $INSTALL_DIR/turnwise"

case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) say "note: $INSTALL_DIR is not on your PATH" ;;
esac
say "next: run 'turnwise init claude' and then 'turnwise doctor'"
