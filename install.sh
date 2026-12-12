#!/bin/sh
# t1.73code installer.
#
# Installs a prebuilt, statically linked t3 binary from GitHub Releases, so a
# Raspberry Pi Zero 2 W never has to compile Rust.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/Epickitrolaz/t1-73code/main/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --service --connect --lan
#
# Environment:
#   T3_VERSION   release tag to install (default: latest)
#   T3_BIN_DIR   install directory (default: ~/.local/bin)
#   T3_REPO      owner/repo override
set -eu

REPO="${T3_REPO:-Epickitrolaz/t1-73code}"
BIN_DIR="${T3_BIN_DIR:-$HOME/.local/bin}"
VERSION="${T3_VERSION:-latest}"
WANT_SERVICE=0
WANT_CONNECT=0
WANT_LAN=0

for arg in "$@"; do
  case "$arg" in
    --service) WANT_SERVICE=1 ;;
    --connect) WANT_CONNECT=1 ;;
    --lan) WANT_LAN=1 ;;
    --version=*) VERSION="${arg#--version=}" ;;
    --bin-dir=*) BIN_DIR="${arg#--bin-dir=}" ;;
    -h|--help)
      sed -n '2,20p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $arg" >&2
      exit 2
      ;;
  esac
done

arch="$(uname -m)"
case "$arch" in
  aarch64|arm64) target="aarch64-unknown-linux-musl" ;;
  x86_64|amd64) target="x86_64-unknown-linux-musl" ;;
  *)
    echo "unsupported architecture: $arch" >&2
    echo "This build ships aarch64 (Pi Zero 2 W) and x86_64 static binaries." >&2
    exit 1
    ;;
esac

asset="t3-${target}"
if [ "$VERSION" = "latest" ]; then
  base="https://github.com/${REPO}/releases/latest/download"
else
  base="https://github.com/${REPO}/releases/download/${VERSION}"
fi

need() { command -v "$1" >/dev/null 2>&1; }
fetch() {
  url="$1"; out="$2"
  if need curl; then
    curl -fL --retry 3 --connect-timeout 20 "$url" -o "$out"
  elif need wget; then
    wget -O "$out" "$url"
  else
    echo "curl or wget is required" >&2
    exit 1
  fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Installing t3 (${target}, ${VERSION})…"
fetch "${base}/${asset}" "${tmp}/t3"

if fetch "${base}/SHA256SUMS" "${tmp}/SHA256SUMS" 2>/dev/null; then
  expected="$(awk -v a="$asset" '$2 == a {print $1}' "${tmp}/SHA256SUMS" | head -n1)"
  if [ -n "$expected" ] && need sha256sum; then
    actual="$(sha256sum "${tmp}/t3" | awk '{print $1}')"
    if [ "$expected" != "$actual" ]; then
      echo "checksum mismatch for ${asset}" >&2
      echo "expected $expected" >&2
      echo "actual   $actual" >&2
      exit 1
    fi
    echo "Checksum verified."
  fi
else
  echo "No SHA256SUMS asset; skipping checksum verification." >&2
fi

mkdir -p "$BIN_DIR"
chmod 755 "${tmp}/t3"
mv "${tmp}/t3" "${BIN_DIR}/t3"
echo "Installed ${BIN_DIR}/t3"

case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    echo
    echo "NOTE: $BIN_DIR is not on PATH. Add this to ~/.profile:"
    echo "  export PATH=\"$BIN_DIR:\$PATH\""
    ;;
esac

if [ "$WANT_SERVICE" -eq 1 ]; then
  service_args=""
  [ "$WANT_CONNECT" -eq 1 ] && service_args="$service_args --connect"
  [ "$WANT_LAN" -eq 1 ] && service_args="$service_args --lan"
  # shellcheck disable=SC2086
  "${BIN_DIR}/t3" service install $service_args || true
else
  echo
  echo "Next steps:"
  echo "  t3 serve                # run in the foreground (binds 0.0.0.0)"
  echo "  t3 service install      # run on boot"
  echo "  t3 pair                 # pairing URL for a client"
  echo "  t3 connect              # public tunnel (installs cloudflared)"
  echo
  echo "Install at least one agent (Codex, Claude Code, Antigravity, Pi) and sign in on this host."
fi
