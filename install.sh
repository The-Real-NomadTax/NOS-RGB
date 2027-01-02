#!/bin/sh
# Installs NOS Control and adds it to your app menu. No root needed. In a downloaded release the program is
# already built; otherwise this builds it.
set -eu
cd "$(dirname "$0")"
settings="${XDG_CONFIG_HOME:-$HOME/.config}"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

# The app was called NOS RGB before. Two at once would both drive the devices, and the old one would
# keep saving its settings.
if pgrep -u "$(id -u)" -x nos-rgb >/dev/null; then
    echo "NOS RGB, as this app was called, is still running. Choose Quit in its tray icon's menu, then run this again." >&2
    exit 1
fi

program=nos-control
if [ ! -f "$program" ]; then
    cargo build --release
    program=target/release/nos-control
fi
install -Dm755 "$program" "$HOME/.local/bin/nos-control"
mkdir -p "$apps"
cat > "$apps/local.nos_control.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=NOS Control
Comment=Cooling, lighting, mouse and keyboard control
Exec="$HOME/.local/bin/nos-control"
Icon=preferences-desktop-color
Categories=Settings;HardwareSettings;
EOF

# Moves what NOS RGB left behind.
if [ -d "$settings/nos-rgb" ]; then
    if [ -e "$settings/nos-control" ]; then
        echo "Left $settings/nos-rgb alone, as there are newer settings in $settings/nos-control."
    else
        mv "$settings/nos-rgb" "$settings/nos-control"
        if [ -f "$settings/nos-control/config.json" ]; then
            sed -i "s/local\.nos_rgb\.off/local.nos_control.off/g; s|$settings/nos-rgb/|$settings/nos-control/|g" "$settings/nos-control/config.json"
        fi
        echo "Moved your settings to $settings/nos-control."
    fi
fi
startup="$settings/autostart/local.nos_rgb.desktop"
if [ -f "$startup" ]; then
    sed 's/NOS RGB/NOS Control/g; s/nos-rgb/nos-control/g; s/nos_rgb/nos_control/g' "$startup" > "$settings/autostart/local.nos_control.desktop"
    rm "$startup"
fi
rm -f "$HOME/.local/bin/nos-rgb" "$apps/local.nos_rgb.desktop"

echo "Installed. Open NOS Control from your app menu. Closing its window leaves it in the tray."
