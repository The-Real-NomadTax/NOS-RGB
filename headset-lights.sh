#!/bin/sh
# Lets the logged-in user control the lights on an Alienware AW520H headset (USB 413c:a519).
# Run it as yourself; it asks for your password when it needs root. `--remove` undoes it.
set -eu

rule=/etc/udev/rules.d/71-nos-control-headset.rules
# From when the app was called NOS RGB.
old=/etc/udev/rules.d/71-nos-rgb-headset.rules

case "${1:-}" in
    "")
        echo 'SUBSYSTEM=="hidraw", ATTRS{idVendor}=="413c", ATTRS{idProduct}=="a519", TAG+="uaccess"' |
            sudo tee "$rule" >/dev/null
        sudo rm -f "$old"
        done="Ready. The headset is on the Lighting page while it is plugged in."
        ;;
    --remove)
        sudo rm -f "$rule" "$old"
        done="Removed. Unplug the headset to take the access away."
        ;;
    *)
        echo "usage: $0 [--remove]" >&2
        exit 2
        ;;
esac
sudo udevadm control --reload
sudo udevadm trigger --settle --subsystem-match=hidraw
echo "$done"
