#!/usr/bin/env bash
# Build a trimmed, lightweight sing-box binary for TinyProxy.
#
# Official sing-box releases bundle tailscale, cloudflared, wireguard, dhcp,
# usbip, openvpn, openconnect, acme, naive, gvisor (~78 MB on darwin/amd64).
# This script keeps only the modules TinyProxy uses (VLESS/Reality/uTLS,
# VMess/SS/Trojan/Hysteria2/TUIC, Clash API) and strips debug symbols.
#
# Usage:
#   ./scripts/build-slim-core.sh [VERSION] [GOOS] [GOARCH]
# Example:
#   ./scripts/build-slim-core.sh v1.14.10 darwin amd64
#   ./scripts/build-slim-core.sh v1.14.10 darwin arm64
#   ./scripts/build-slim-core.sh v1.14.10 windows amd64

set -euo pipefail

VERSION="${1:-v1.14.10}"
TARGET_OS="${2:-$(go env GOOS 2>/dev/null || uname -s | tr '[:upper:]' '[:lower:]')}"
TARGET_ARCH="${3:-$(go env GOARCH 2>/dev/null || uname -m)}"

if [ "$TARGET_ARCH" = "x86_64" ]; then
  TARGET_ARCH="amd64"
elif [ "$TARGET_ARCH" = "aarch64" ]; then
  TARGET_ARCH="arm64"
fi

if ! command -v go >/dev/null 2>&1; then
  echo "error: Go is required to build slim sing-box." >&2
  echo "Install Go first (e.g. 'brew install go' on macOS)." >&2
  exit 1
fi

TAGS="with_utls,with_quic,with_clash_api"
OUT_DIR=".tinyproxy/core"
BIN_NAME="sing-box"
if [ "$TARGET_OS" = "windows" ]; then
  BIN_NAME="sing-box.exe"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Cloning sing-box ${VERSION}..."
git clone --depth 1 --branch "$VERSION" https://github.com/SagerNet/sing-box.git "$TMP_DIR/sing-box"

mkdir -p "$OUT_DIR"
echo "Building slim sing-box (${TARGET_OS}/${TARGET_ARCH}, tags=${TAGS})..."
(
  cd "$TMP_DIR/sing-box"
  CGO_ENABLED=0 GOOS="$TARGET_OS" GOARCH="$TARGET_ARCH" go build \
    -v \
    -trimpath \
    -tags "$TAGS" \
    -ldflags "-s -w -X 'github.com/sagernet/sing-box/constant.Version=${VERSION}-slim'" \
    -o "$OLDPWD/${OUT_DIR}/${BIN_NAME}" \
    ./cmd/sing-box
)

echo "Done: ${OUT_DIR}/${BIN_NAME}"
ls -lh "${OUT_DIR}/${BIN_NAME}"
