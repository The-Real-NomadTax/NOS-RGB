# NOS Control in detail

How each part works, what it needs and where its limits are. For what the app is and how to set it up, see the
[README](../README.md).

## The app

- No root needed, but liquidctl's udev rules must be installed (`pacman -S liquidctl`).
- Speed curves run on the cooler itself, but it forgets them when the PC restarts. The app sets them
  again when it starts. They follow coolant temperature, and always reach 100%
  at 59 °C. The pump can't go below 40%.
- Closing the window leaves the app in the tray; quit it from the tray icon's menu. "Open in tray on
  startup" starts it that way when you log in. Turn that on from the installed app, not `just run`,
  which also stops when its terminal closes.
- Moving lighting effects and the Temperatures screen only run while the app is running (the tray counts).
- Settings are saved in `~/.config/nos-control/config.json`.
- `nos-control --background` starts it in the tray, `nos-control status` prints temperatures and speeds, and
  `nos-control --version` its version.
- It was called NOS RGB before. Quit that, and `./install.sh` moves its settings over. The setup scripts
  below still work as they were; running one again renames what it installed.
- Fans plugged into the motherboard need a driver for speed control; see [Motherboard fans](#motherboard-fans).

## Lighting effects

Every effect is a [REXF](https://github.com/Aspenini/ConjureRGB/tree/master/spec/rexf) file, and all
lights play the same ones. **Add…** on the Lighting page adds your own, or drop a `.rexf` file there.

- Added effects are copied to `~/.config/nos-control/effects`. Delete the file and restart the app to
  remove one.
- The app works out each LED's color about 30 times a second, so moving effects freeze when you quit
  it. Still ones stay.
- An NZXT channel with more than 40 LEDs, or an accessory the app doesn't know, shows one color at a
  time.
- Effects made to follow music, the screen or a temperature (`CONJURE_live`) play, but don't react.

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
- It can't tell how many LEDs there are either, so a header shows one color at a time until you set
  that: pick the header on the Lighting page and move "LEDs", up to 240. Effects then run along them.
- The chip's USB link is slow, so set the real number of LEDs: 8 take 5 ms to change, 240 take 91.
  Moving effects run at up to 30 changes a second. Meanwhile, those on headers without a number of
  LEDs change only once a second, to not hold the others up.
- It works on any kernel, including `linux-cachyos-eac`.

## Graphics card lights

The Gigabyte Radeon RX 9070 XT GAMING OC is on the Lighting page as "Graphics card".

- Access without root comes from ddcutil's udev rule (`pacman -S ddcutil`, then restart).
- It needs Linux 6.15 or newer.
- Each fan and the side logo shows one color at a time. In moving effects each changes about 5 times a
  second, because the graphics driver uses a lot of CPU for every change.
- Other cards are left alone, even if they have a similar chip.

## Headset lights

The alienheads on an Alienware AW520H (USB `413c:a519`) are on the Lighting page as "Headset" while it
is plugged in over USB. `./headset-lights.sh` adds a rule that lets you use them without root. Undo it
with `./headset-lights.sh --remove`.

- Both sides show the same color. Moving effects change it up to 14 times a second.
- The lights are off when the headset uses its 3.5 mm adapter.

## Logitech G502 mice

A G502 is on the Lighting page as "Mouse", and the Mouse page sets what its buttons do: a mouse button, a
key with any of Ctrl, Shift, Alt and Super held, a media key, something the mouse does itself (like
changing its DPI), or nothing. `./mouse.sh` adds a rule that lets you use it without root. Undo it with
`./mouse.sh --remove`.

- Only the G502 X PLUS was tested. The Proteus Core, Proteus Spectrum, HERO, LIGHTSPEED, X and X
  LIGHTSPEED should work too, as the app asks the mouse what it can do. The Proteus Core, X and X
  LIGHTSPEED have no lights the app can set.
- Buttons are saved on the mouse, in the profile it is using, so they work without the app and on other
  computers. "With G-Shift held" gives every button a second use while one set to "G-Shift (hold)" is down.
- Before changing anything for the first time, the app copies the profile to `~/.config/nos-control/mouse`.
  "Restore old buttons" puts the buttons back from there.
- Macros, DPI values and switching profiles for each game aren't supported. Macros made by other programs
  stay until you replace them.
- On a wireless mouse, lights go out after the time set on the mouse (5 minutes on the X PLUS), and come
  back when you use it. Lights, and moving effects most of all, use its battery.
- When you quit the app, the mouse goes back to its own lighting.

## Keychron K2 Max keyboards

With its cable plugged in and the switch on its side on Cable, a K2 Max (US layout, RGB, USB `3434:0a20`)
is on the Lighting page as "Keyboard". The Keyboard page sets what its keys do: a key with any of Ctrl,
Shift, Alt and Super held, a media key, a mouse button, something the keyboard does itself, or nothing.
`./keyboard.sh` adds a rule that lets you use it without root. Undo it with `./keyboard.sh --remove`.

- It can't be set over 2.4 GHz or Bluetooth, as its firmware doesn't pass settings on from there. Keys and
  the lighting under "Lighting on its own" are saved on the keyboard, so they stay when you go back to them.
- Effects from the Lighting page light each key by itself, 20 times a second. They need firmware 1.1 or
  newer, which [Keychron](https://www.keychron.com/pages/firmware-and-json-files-of-the-keychron-qmk-k-pro-and-k-max-series-keyboards)
  has; updating clears the keyboard's settings. Keys and its own lighting work with older ones too.
- The keyboard has one brightness for all its keys, so where an effect fades, each key is either lit or dark.
- There is a set of keys for each side of the Mac and Windows switch, and for while Fn is held.
- Before changing a key for the first time, the app copies them all to `~/.config/nos-control/keyboard`.
  "Restore old keys" puts them back from there.
- Making macros isn't supported. Ones made by other programs stay until you replace them.
- When you quit the app, the keyboard goes back to its own lighting.

## Development

The `justfile` has everything (`pacman -S just`):

```sh
just                        # list the recipes
just test                   # no hardware touched
just test-hardware          # drives the real cooler, LCD and lights
just test-motherboard-fans  # drives the real motherboard fans
just test-motherboard-lights  # drives the motherboard's RGB headers
just test-headset           # drives the headset's lights
just test-mouse-lights      # drives a G502's lights
just test-mouse-buttons     # changes a G502's last button and puts it back
just test-keyboard-lights   # drives a K2 Max's lights
just test-keyboard-keys     # changes a K2 Max's last key with Fn and puts it back
just test-compare-fans      # sends one light round every fan, to compare them by eye
just test-lights            # plays effects on every light at once
just snap lighting out.png  # render a page without a window
```

Rune is pre-release, so `Cargo.toml` pins one revision. Protocol details come from other open-source
projects, liquidctl, Solaar and libratbag among them. The headset's come from recording what Alienware
Command Center sends, and the K2 Max's from its firmware's source
([Keychron's QMK](https://github.com/Keychron/qmk_firmware)). The REXF reader and the effects in
`assets/effects` come from ConjureRGB (MIT and CC0); "Off" is our own. Inter is bundled under
`assets/Inter-LICENSE.txt`.

### Releases

Releases follow the version in `Cargo.toml`. To make one:

1. Raise `version` in `Cargo.toml`, and run `cargo build` so `Cargo.lock` follows.
2. Add a section for it to the top of `CHANGELOG.md`. It becomes the text of the release.
3. Commit and push that to `main`, then run `just release`.

That pushes a tag such as `v0.1.1`. GitHub then builds the app, runs the tests and publishes the download
(`.github/workflows/release.yml`), which takes about 10 minutes. Starting that workflow by hand on GitHub only builds
the download, without publishing it.
