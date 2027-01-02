#!/bin/sh
# Lets the logged-in user control the keys and lights of a Keychron K2 Max (US layout, RGB).
# Run it as yourself; it asks for your password when it needs root. `--remove` undoes it.
set -eu

rule=/etc/udev/rules.d/71-nos-control-keyboard.rules

case "${1:-}" in
    "")
        # Only the interface for settings (the second one), not those that carry what you type.
        echo 'SUBSYSTEM=="hidraw", DEVPATH=="*:1.1/0003:3434:0A20.*", TAG+="uaccess"' |
            sudo tee "$rule" >/dev/null
        done="Ready. With its cable plugged in and its switch on Cable, the keyboard is on the Lighting and Keyboard pages."
        ;;
    --remove)
        sudo rm -f "$rule"
        done="Removed. Unplug the keyboard to take the access away."
        ;;
    *)
        echo "usage: $0 [--remove]" >&2
        exit 2
        ;;
esac
sudo udevadm control --reload
sudo udevadm trigger --settle --subsystem-match=hidraw
echo "$done"
