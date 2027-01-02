#!/bin/sh
# Sets up speed control for fans plugged into the motherboard (MSI boards with an NCT6687 chip).
# Run it as yourself; it asks for your password when it needs root. `--remove` undoes it.
set -eu

unit=/etc/systemd/system/nos-control-fans.service
options=/etc/modprobe.d/nos-control-fans.conf
package=nct6687d-dkms-git
# From when the app was called NOS RGB.
old_unit=/etc/systemd/system/nos-rgb-fans.service
old_options=/etc/modprobe.d/nos-rgb-fans.conf

if [ "$(id -u)" = 0 ]; then
    echo "Run this as yourself, not as root." >&2
    exit 1
fi

remove_old() {
    if [ -e "$old_unit" ]; then sudo systemctl disable --now nos-rgb-fans.service || true; fi
    sudo rm -f "$old_unit" "$old_options"
}

if [ "${1:-}" = --remove ]; then
    # Unloading the driver gives every fan back to the BIOS.
    sudo systemctl disable --now nos-control-fans.service || true
    remove_old
    sudo rm -f "$unit" "$options"
    sudo systemctl daemon-reload
    if pacman -Q "$package" >/dev/null 2>&1; then sudo pacman -Rs "$package"; fi
    echo "Removed."
    exit 0
elif [ $# -gt 0 ]; then
    echo "usage: $0 [--remove]" >&2
    exit 2
fi

# Skips the build file review menus; it still asks before installing.
yay -S --needed --answerclean None --answerdiff None --noremovemake "$package"

remove_old

# MSI's 800-series boards ignore a plain speed setting on system fan headers. This makes the driver
# set the whole fan curve instead; it puts the BIOS's own curve back afterwards.
echo "options nct6687 msi_fan_brute_force=1" | sudo tee "$options" >/dev/null

# Loads the driver only on kernels it was built for, and lets the wheel group set fan speeds.
sudo tee "$unit" >/dev/null <<'UNIT'
[Unit]
Description=Motherboard fan control for NOS Control
ConditionPathExistsGlob=|/usr/lib/modules/%v/updates/nct6687.ko*
ConditionPathExistsGlob=|/usr/lib/modules/%v/updates/dkms/nct6687.ko*

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/modprobe nct6687
ExecStart=/bin/sh -ec 'cd /sys/devices/platform/nct6687.*/hwmon/hwmon*; chgrp wheel pwm* fan_control_watchdog; chmod g+w pwm* fan_control_watchdog'
ExecStop=/usr/bin/modprobe -r nct6687

[Install]
WantedBy=multi-user.target
UNIT
sudo systemctl daemon-reload
sudo systemctl enable nos-control-fans.service

if [ "$(cat /sys/module/module/parameters/sig_enforce 2>/dev/null)" = Y ]; then
    echo
    echo "Installed, but this kernel ($(uname -r)) only loads drivers signed by its own build."
    echo "Restart and pick another kernel, such as linux-cachyos, in the boot menu to control these fans."
elif sudo systemctl restart nos-control-fans.service && [ -e /sys/module/nct6687 ]; then
    echo "Ready. The fans appear on the Cooling page once they have turned."
else
    echo "The driver did not load. See: journalctl -b -u nos-control-fans.service" >&2
    exit 1
fi
