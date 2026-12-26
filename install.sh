#!/bin/sh
# Builds NOS RGB and adds it to your app menu. No root needed.
set -eu
cd "$(dirname "$0")"
cargo build --release
install -Dm755 target/release/nos-rgb "$HOME/.local/bin/nos-rgb"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$apps"
cat > "$apps/local.nos_rgb.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=NOS RGB
Comment=Fan, pump, lighting and LCD control
Exec="$HOME/.local/bin/nos-rgb"
Icon=preferences-desktop-color
Categories=Settings;HardwareSettings;
EOF
echo "Installed. Open NOS RGB from your app menu. Closing its window leaves it in the tray."
