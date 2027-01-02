# NOS Control

One app for the cooling, lights, mouse and keyboard of a Linux PC, instead of a separate Windows program for
each brand.

![The Lighting page, with an effect on every device](docs/images/lighting.png)

## What it does

- **Cooling:** shows temperatures and fan speeds, and runs the pump and fans on ready-made profiles, a fixed
  speed or your own curve.
- **Lighting:** plays the same effects on everything from the fans to the keyboard. There are 21 to choose
  from, each with its own colors and settings, and you can add more.
- **Cooler screen:** shows live temperatures, a picture or a GIF.
- **Mouse:** sets what each button does.
- **Keyboard:** sets what each key does, by clicking it on a picture of the keyboard.

It stays in the tray and can start with your PC. Button and key changes are saved on the mouse and keyboard
themselves, and you can always go back to the old ones.

| Cooling | Keyboard | Cooler screen |
|---|---|---|
| ![The Cooling page](docs/images/cooling.png) | ![The Keyboard page](docs/images/keyboard.png) | ![The Display page](docs/images/display.png) |

## What it works with

| Device | What you can control |
|---|---|
| NZXT Kraken Elite (2024) | Pump, radiator fans, lights and screen |
| NZXT RGB Controller | Lights |
| MSI motherboards with an NCT6687 chip | Fans |
| MSI 800-series motherboards | Lights on the ARGB headers |
| Gigabyte Radeon RX 9070 XT GAMING OC | Lights |
| Alienware AW520H headset | Lights |
| Logitech G502 mice | Buttons, and lights on most models |
| Keychron K2 Max (US layout, RGB), on its cable | Keys and lights |

It was made for one particular PC, so it has only been tested with that PC's parts. Of the G502 mice, that is
the G502 X PLUS.

## Getting started

1. Download the `.tar.gz` file from the
   [latest release](https://github.com/The-Real-NomadTax/NOS-Control/releases/latest) and unpack it.
2. Run `./install.sh` in the unpacked folder.
3. Open NOS Control from your app menu.

It needs a 64-bit PC and a Linux version from 2024 or newer, and is made on an Arch-based one. To update, do the
same with the newer release; your settings stay. To build it yourself instead, install
[Rust](https://www.rust-lang.org/tools/install), clone this repository and run `./install.sh` in it.

Each device needs access set up once, so run only what you have:

| For | Run |
|---|---|
| NZXT cooler and controller | `sudo pacman -S liquidctl` |
| Motherboard fans | `./motherboard-fans.sh` |
| Motherboard lights | `./motherboard-lights.sh` |
| Graphics card lights | `sudo pacman -S ddcutil`, then restart |
| Headset | `./headset-lights.sh` |
| Mouse | `./mouse.sh` |
| Keyboard | `./keyboard.sh` |

The scripts ask for your password, and each one undoes its changes when run with `--remove`. The app itself
never needs root.

If you used this app when it was called NOS RGB, quit that first. `./install.sh` moves your settings over.

## More

The [changelog](CHANGELOG.md) lists what is new in each release.
[NOS Control in detail](docs/details.md) covers how each device works, its limits, and how to develop and test
the app.

## Credits

Built with [Rune](https://github.com/anomalyco/rune). The effects come from
[ConjureRGB](https://github.com/Aspenini/ConjureRGB), and what the devices understand was learned with the help
of other open-source projects, liquidctl, Solaar and libratbag among them.

## License

[MIT](LICENSE). The bundled Inter font and the effects from ConjureRGB keep their own licenses (the
[SIL Open Font License](assets/Inter-LICENSE.txt) and CC0).
