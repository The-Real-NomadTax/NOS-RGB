#!/bin/sh
# Lets the logged-in user control the lights and buttons of Logitech G502 mice.
# Run it as yourself; it asks for your password when it needs root. `--remove` undoes it.
set -eu

rule=/etc/udev/rules.d/71-nos-control-mouse.rules
# On a cable: Proteus Core, Proteus Spectrum, HERO, LIGHTSPEED, X, X LIGHTSPEED, X PLUS.
# On their receivers: LIGHTSPEED, X LIGHTSPEED, X PLUS.
mice="C07D C332 C08B C08D C099 C098 C095 407F 409F 4099"

case "${1:-}" in
    "")
        # The kernel names a mouse by its own number, even behind a receiver that serves others too.
        for id in $mice; do
            echo "SUBSYSTEM==\"hidraw\", KERNELS==\"0003:046D:$id.*\", TAG+=\"uaccess\""
        done | sudo tee "$rule" >/dev/null
        done="Ready. The mouse is on the Lighting and Mouse pages. If it is wireless, move it to wake it up."
        ;;
    --remove)
        sudo rm -f "$rule"
        done="Removed. Unplug the mouse or its receiver to take the access away."
        ;;
    *)
        echo "usage: $0 [--remove]" >&2
        exit 2
        ;;
esac
sudo udevadm control --reload
sudo udevadm trigger --settle --subsystem-match=hidraw
echo "$done"
