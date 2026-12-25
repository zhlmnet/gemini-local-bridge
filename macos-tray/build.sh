#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
APP_DIR="$SCRIPT_DIR/GeminiBridgeTray.app"
BIN_DIR="$APP_DIR/Contents/MacOS"

mkdir -p "$BIN_DIR"

swiftc -O "$SCRIPT_DIR/main.swift" -framework AppKit -o "$BIN_DIR/GeminiBridgeTray"

# Bundle the compiled Rust MCP & tunnel binary inside the .app so GeminiBridgeTray.app is self-contained
RUST_BIN="$SCRIPT_DIR/../target/release/gemini-local-bridge"
if [ -x "$RUST_BIN" ]; then
  cp "$RUST_BIN" "$BIN_DIR/gemini-local-bridge"
  chmod +x "$BIN_DIR/gemini-local-bridge"
fi

cat > "$APP_DIR/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>GeminiBridgeTray</string>
  <key>CFBundleIdentifier</key>
  <string>local.gemini-bridge.tray</string>
  <key>CFBundleName</key>
  <string>GeminiBridgeTray</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>LSUIElement</key>
  <true/>
</dict>
</plist>
EOF

echo "Built: $APP_DIR"
