#!/bin/sh
# One-line installer for openvpn-status.
# Downloads a prebuilt release binary for your platform and installs it.
#
#   curl -fsSL https://raw.githubusercontent.com/StarSparkleNova/openvpn-status-rust/master/install.sh | sh
#
# Environment overrides:
#   INSTALL_DIR  install location (default: /usr/local/bin when root, else ~/.local/bin)
#   BASE_URL     release download base (default: GitHub latest release)
set -eu

REPO="StarSparkleNova/openvpn-status-rust"
BIN="openvpn-status"

fail() { echo "error: $*" >&2; exit 1; }

# --- pick a downloader -------------------------------------------------------
if command -v curl >/dev/null 2>&1; then
  dl() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  dl() { wget -q "$1" -O "$2"; }
else
  fail "need curl or wget to download the release"
fi

# --- detect platform ---------------------------------------------------------
os_raw=$(uname -s)
arch_raw=$(uname -m)

case "$os_raw" in
  Linux) os="linux" ;;
  Darwin) os="apple-darwin" ;;
  MINGW* | MSYS* | CYGWIN*) fail "on Windows, download the .zip from the Releases page" ;;
  *) fail "unsupported operating system '$os_raw'" ;;
esac

case "$arch_raw" in
  x86_64 | amd64) arch="x86_64" ;;
  aarch64 | arm64) arch="aarch64" ;;
  *) fail "unsupported architecture '$arch_raw'" ;;
esac

# Prefer the statically-linked musl build on Linux for portability.
if [ "$os" = "linux" ]; then
  target="${arch}-unknown-linux-musl"
else
  target="${arch}-${os}"
fi

asset="${BIN}-${target}.tar.gz"
BASE_URL="${BASE_URL:-https://github.com/${REPO}/releases/latest/download}"
url="${BASE_URL}/${asset}"

# --- choose install dir ------------------------------------------------------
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
dl "$url" "$tmp/$asset" || fail "download failed (is there a release for ${target}?)"

# --- optional checksum verification (best effort) ----------------------------
if dl "${url}.sha256" "$tmp/$asset.sha256" 2>/dev/null; then
  if command -v sha256sum >/dev/null 2>&1; then
    ( cd "$tmp" && sha256sum -c "$asset.sha256" >/dev/null 2>&1 ) \
      && echo "Checksum OK" \
      || fail "checksum mismatch for ${asset}"
  elif command -v shasum >/dev/null 2>&1; then
    ( cd "$tmp" && shasum -a 256 -c "$asset.sha256" >/dev/null 2>&1 ) \
      && echo "Checksum OK" \
      || fail "checksum mismatch for ${asset}"
  fi
fi

# --- extract and locate the binary ------------------------------------------
tar -xzf "$tmp/$asset" -C "$tmp" || fail "could not extract ${asset}"

src=$(find "$tmp" -type f -name "$BIN" | head -n 1)
[ -n "$src" ] || fail "binary '$BIN' not found in archive"

mkdir -p "$dir"
install -m 0755 "$src" "$dir/$BIN" 2>/dev/null || cp "$src" "$dir/$BIN"
chmod +x "$dir/$BIN"

echo "Installed $dir/$BIN"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Note: add $dir to your PATH to run '$BIN' from anywhere." ;;
esac