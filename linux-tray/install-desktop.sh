#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TRAY_SCRIPT="$SCRIPT_DIR/gemini_bridge_tray.py"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
DESKTOP_FILE="$APP_DIR/gemini-bridge-tray.desktop"

if [[ ! -f "$TRAY_SCRIPT" ]]; then
  echo "Error: $TRAY_SCRIPT not found." >&2
  exit 1
fi

chmod +x "$TRAY_SCRIPT"
mkdir -p "$APP_DIR"

cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=Gemini Bridge Tray
Comment=Manual handoff helper for Gemini Local Bridge (never auto-sends Enter)
Exec=python3 "$TRAY_SCRIPT"
Icon=network-transmit-receive-symbolic
Terminal=false
Categories=Development;Utility;
StartupNotify=false
EOF

echo "Installed desktop entry: $DESKTOP_FILE"

if [[ "${1:-}" == "--autostart" ]]; then
  AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
  mkdir -p "$AUTOSTART_DIR"
  cp "$DESKTOP_FILE" "$AUTOSTART_DIR/gemini-bridge-tray.desktop"
  echo "Enabled autostart: $AUTOSTART_DIR/gemini-bridge-tray.desktop"
fi
