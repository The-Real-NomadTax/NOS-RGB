# NOS RGB

Controls an NZXT Kraken Elite (2024) and NZXT RGB Controller on Linux: pump and radiator fan
speeds, fan and pump ring lighting, and the LCD (live temperatures, images and GIFs). Built with
[Rune](https://github.com/anomalyco/rune).

```sh
./install.sh            # build and add to the app menu
nos-rgb                 # open the window; closing it leaves the app in the tray
nos-rgb --background    # start in the tray with saved settings applied
nos-rgb status          # print temperatures and speeds
```

- No root needed, but liquidctl's udev rules must be installed (`pacman -S liquidctl`).
- Speed curves run on the cooler itself, but it forgets them when the PC restarts. The app sets them
  again when it starts. They follow coolant temperature, and always reach 100%
  at 59 °C. The pump can't go below 40%.
- Closing the window leaves the app in the tray; quit it from the tray icon's menu. "Open in tray on
  startup" starts it that way when you log in. Turn that on from the installed app, not `just run`,
  which also stops when its terminal closes.
- The Temperatures screen only updates while the app is running (the tray counts).
- Settings are saved in `~/.config/nos-rgb/config.json`.
- Fans plugged into the motherboard need a driver for speed control; see below.

## Motherboard fans

`./motherboard-fans.sh` installs a third-party kernel driver for MSI boards with an NCT6687 fan
chip ([nct6687d](https://github.com/Fred78290/nct6687d), from the AUR), loads it at startup and lets
the `wheel` group set fan speeds. Undo it with `./motherboard-fans.sh --remove`.

- It can't work on `linux-cachyos-eac`, the Easy Anti-Cheat kernel, which only loads drivers signed
  by its own build. Pick `linux-cachyos` in the boot menu instead. Everything else in the app works
  on either kernel.
- These fans follow the hotter of CPU and GPU, and run at full speed from 95 °C. Each one stays on
  its BIOS setting until you pick a profile.
- The motherboard eases fans toward a new speed by about 2% a second, so big changes take a while.
- They are controlled by the app, so it must be running (the tray counts). Within 30 seconds of it
  stopping, even by a crash, the driver gives the fans back to the BIOS.

## Motherboard RGB headers

Fans plugged into the NZXT controller work as they are. For lights plugged into the motherboard's
ARGB headers, `./motherboard-lights.sh` adds a rule that lets you use MSI's Mystic Light chip (USB
`0db0:0076`, on 800-series boards) without root. Undo it with `./motherboard-lights.sh --remove`.

- The board can't tell what is plugged in, so all four headers are always listed. The 12 V `JRGB`
  header isn't supported.
- The chip has its own effects, so animated ones show the closest match.
- It works on any kernel, including `linux-cachyos-eac`.

## Development

The `justfile` has everything (`pacman -S just`):

```sh
just                        # list the recipes
just test                   # no hardware touched
just test-hardware          # drives the real cooler, LCD and lights
just test-motherboard-fans  # drives the real motherboard fans
just test-motherboard-lights  # drives the motherboard's RGB headers
just snap lighting out.png  # render a page without a window
```

Rune is pre-release, so `Cargo.toml` pins one revision. Protocol details come from the liquidctl
and OpenRGB projects. Inter is bundled under `assets/Inter-LICENSE.txt`.
