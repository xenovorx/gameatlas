#!/usr/bin/env bash
set -euo pipefail

REPO="${GAMEATLAS_REPO:-xenovorx/gameatlas}"
BIN_DIR="${HOME}/.local/bin"

OS="$(uname -s)"
ARCH="$(uname -m)"
case "${OS}/${ARCH}" in
  Linux/x86_64)   TARGET="x86_64-unknown-linux-musl" ;;
  Linux/aarch64)  TARGET="aarch64-unknown-linux-musl" ;;
  Darwin/arm64)   TARGET="aarch64-apple-darwin" ;;
  Darwin/x86_64)  TARGET="x86_64-apple-darwin" ;;
  *)
    echo "Unsupported platform: ${OS}/${ARCH}" >&2
    exit 1
    ;;
esac

echo "Checking latest GameAtlas release from github.com/${REPO}..."
LOC="$(curl -fsSI "https://github.com/${REPO}/releases/latest/download/_" \
  | awk 'tolower($1)=="location:" {gsub("\r","",$2); print $2; exit}')"
TAG="${LOC##*/releases/download/}"
TAG="${TAG%%/*}"
if [ -z "${TAG}" ]; then
  echo "Could not resolve latest release tag from GitHub." >&2
  exit 1
fi

ASSET="gameatlas-${TAG}-${TARGET}.tar.gz"
TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

echo "Downloading ${ASSET}..."
curl -fsSL -o "${TMP}/${ASSET}" "https://github.com/${REPO}/releases/download/${TAG}/${ASSET}"
curl -fsSL -o "${TMP}/SHA256SUMS" "https://github.com/${REPO}/releases/download/${TAG}/SHA256SUMS"

EXPECTED="$(awk -v f="${ASSET}" '{gsub(/^\*/,"",$2); if ($2==f || $2 ~ ("/" f "$")) {print tolower($1); exit}}' "${TMP}/SHA256SUMS")"
if [ -z "${EXPECTED}" ]; then
  echo "Checksum for ${ASSET} not found in SHA256SUMS." >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "${TMP}/${ASSET}" | awk '{print tolower($1)}')"
else
  ACTUAL="$(shasum -a 256 "${TMP}/${ASSET}" | awk '{print tolower($1)}')"
fi

if [ "${ACTUAL}" != "${EXPECTED}" ]; then
  echo "SHA-256 mismatch for ${ASSET}!" >&2
  exit 1
fi

mkdir -p "${BIN_DIR}"
tar -xzf "${TMP}/${ASSET}" -C "${TMP}"
install -m 755 "${TMP}/gameatlas" "${BIN_DIR}/gameatlas"
echo "Installed ${BIN_DIR}/gameatlas (${TAG})."

if [ "${OS}" = "Linux" ]; then
  mkdir -p "${HOME}/.local/share/applications"
  cat > "${HOME}/.local/share/applications/gameatlas.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=GameAtlas
Comment=Companion map and game setup
Exec=xdg-open http://localhost:8791/
Terminal=false
Categories=Game;Utility;
DESKTOP

  if command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
    UNIT_DIR="${HOME}/.config/systemd/user"
    mkdir -p "${UNIT_DIR}"
    cat > "${UNIT_DIR}/gameatlas.service" <<'UNIT'
[Unit]
Description=GameAtlas companion map server
After=network-online.target

[Service]
ExecStart=%h/.local/bin/gameatlas --no-qr
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
UNIT
    systemctl --user daemon-reload
    systemctl --user enable gameatlas
    systemctl --user restart gameatlas
    echo "Started background service gameatlas.service."
  else
    echo "Run ${BIN_DIR}/gameatlas to start the server."
  fi

  if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -qi "Status: active"; then
    echo "Note: ufw is active. To let your phone connect over Wi-Fi, allow port 8791:"
    echo "  sudo ufw allow 8791/tcp"
  fi
fi

echo ""
echo "Open in your browser to set up games: http://localhost:8791/setup"
