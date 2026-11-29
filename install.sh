#!/bin/sh
# One-line installer for openvpn-status.
# Downloads a prebuilt release binary for your platform and installs it.
#
#   curl -fsSL https://raw.githubusercontent.com/StarSparkleNova/openvpn-status-rust/master/install.sh | sh
#
# Set INSTALL_DIR to override the install location (default: /usr/local/bin when
# root, otherwise ~/.local/bin).
set -eu

REPO="StarSparkleNova/openvpn-status-rust"
BIN="openvpn-status"

os_raw=$(uname -s)
arch_raw=$(uname -m)

case "$os_raw" in
  Linux) os="linux" ;;
  Darwin) os="apple-darwin" ;;
  *) echo "error: unsupported operating system '$os_raw'" >&2; exit 1 ;;
esac

case "$arch_raw" in
  x86_64 | amd64) arch="x86_64" ;;
  aarch64 | arm64) arch="aarch64" ;;
  *) echo "error: unsupported architecture '$arch_raw'" >&2; exit 1 ;;
esac

# Prefer the statically-linked musl build on Linux for portability.
if [ "$os" = "linux" ]; then
  target="${arch}-unknown-linux-musl"
else
  target="${arch}-${os}"
fi

asset="${BIN}-${target}.tar.gz"
url="https://github.com/${REPO}/releases/latest/download/${asset}"

if [ -n "${INSTALL_DIR:-}" ]; then
  dir="$INSTALL_DIR"
elif [ "$(id -u)" = "0" ] && [ -w /usr/local/bin ]; then
  dir="/usr/local/bin"
else
  dir="${HOME}/.local/bin"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "Downloading ${url}"
if ! curl -fsSL "$url" -o "$tmp/$asset"; then
  echo "error: download failed (is there a release for ${target}?)" >&2
  exit 1
fi

tar -xzf "$tmp/$asset" -C "$tmp"

mkdir -p "$dir"
src="$tmp/${BIN}-${target}/${BIN}"
if [ -f "$src" ]; then
  install -m 0755 "$src" "$dir/$BIN" 2>/dev/null || cp "$src" "$dir/$BIN"
else
  echo "error: binary not found in archive" >&2
  exit 1
fi
chmod +x "$dir/$BIN"

echo "Installed $dir/$BIN"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Note: add $dir to your PATH to run '$BIN' from anywhere." ;;
esac