#!/bin/sh
# Lets the logged-in user control the motherboard's RGB headers (MSI Mystic Light, USB 0db0:0076).
# Run it as yourself; it asks for your password when it needs root. `--remove` undoes it.
set -eu

rule=/etc/udev/rules.d/71-nos-control.rules
# From when the app was called NOS RGB.
old=/etc/udev/rules.d/71-nos-rgb.rules

case "${1:-}" in
    "")
        echo 'SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0db0", ATTRS{idProduct}=="0076", TAG+="uaccess"' |
            sudo tee "$rule" >/dev/null
        sudo rm -f "$old"
        done="Ready. The motherboard's headers are on the Lighting page."
        ;;
    --remove)
        sudo rm -f "$rule" "$old"
        done="Removed. Restart to take the access away."
        ;;
    *)
        echo "usage: $0 [--remove]" >&2
        exit 2
        ;;
esac
sudo udevadm control --reload
sudo udevadm trigger --settle --subsystem-match=hidraw
echo "$done"
