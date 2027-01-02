//! The graphics card's own lights: Gigabyte RGB Fusion on the Radeon RX 9070 XT GAMING OC.
//!
//! The lighting chip sits on an I2C bus the card keeps for its maker, away from the monitors'. Each
//! fan and the logo can have one color. Nothing is saved to the chip's flash; the app sends the
//! colors again when it starts.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::effects::{Place, Rgb};
use crate::stage::Driver;

/// Name the amdgpu driver gives the bus, since Linux 6.15.
const BUS: &str = "AMDGPU DM i2c OEM bus";
/// PCI subsystem vendor and device of the supported card. Others may have something else entirely
/// at this address, so they are never written to.
const CARD: (&str, &str) = ("0x1458", "0x2424");
const ADDRESS: libc::c_ulong = 0x75;
/// `ioctl` that picks the chip further reads and writes go to.
const I2C_SLAVE: libc::Ioctl = 0x0703;

const LEN: usize = 64;
/// Left, center and right fan, then the logo on the side.
pub const LEDS: [Place; 4] = [[1.0 / 6.0, 0.5], [0.5, 0.5], [5.0 / 6.0, 0.5], [0.5, 0.0]];
/// The LED each of the chip's parts takes its color from. Gigabyte's own software also sends the
/// last two, which this card doesn't use.
const PARTS: [usize; 6] = [2, 0, 1, 3, 3, 3];
const BRIGHT: u8 = 10;
const NORMAL_SPEED: u8 = 3;

type Packet = [u8; LEN];

pub struct Gpu {
    file: File,
    /// The color last sent to each fan and the logo while an effect moves; empty otherwise.
    passing: Option<[Option<Rgb>; LEDS.len()]>,
    settled: bool,
}

impl Gpu {
    /// Opens the card's lighting chip, or `None` when there is no supported card.
    pub fn open() -> io::Result<Option<Gpu>> {
        let Some(node) = find(Path::new("/sys/bus/i2c/devices")) else { return Ok(None) };
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&node)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", node.display())))?;
        // SAFETY: `I2C_SLAVE` takes the address by value and touches no memory of ours.
        if unsafe { libc::ioctl(file.as_raw_fd(), I2C_SLAVE, ADDRESS) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut gpu = Gpu { file, passing: None, settled: true };
        let id = gpu.identify()?;
        if !matches!(id, [1, 1 | 2, 1, _]) {
            return Err(io::Error::other(format!("its lighting chip sent an unexpected reply ({id:02x?})")));
        }
        Ok(Some(gpu))
    }

    /// Asks the chip what it is.
    pub fn identify(&mut self) -> io::Result<[u8; 4]> {
        let mut query = [0; LEN];
        query[..2].copy_from_slice(&[0x10, 0x01]);
        self.file.write_all(&query)?;
        let mut id = [0; 4];
        self.file.read_exact(&mut id)?;
        Ok(id)
    }
}

impl Driver for Gpu {
    fn set(&mut self, _: u8, colors: &[Rgb], moving: bool) -> io::Result<()> {
        let Ok(colors) = <&[Rgb; LEDS.len()]>::try_from(colors) else { return Ok(()) };
        if !moving {
            (self.passing, self.settled) = (None, true);
            return (0..).zip(PARTS).try_for_each(|(part, led)| self.file.write_all(&packet(part, colors[led], false)));
        }
        // The graphics driver keeps a CPU core busy for the 9 ms a packet takes, so only the part
        // that is furthest off gets one each time.
        let shown = self.passing.get_or_insert_default();
        if let Some(led) = furthest_off(shown, colors) {
            shown[led] = Some(colors[led]);
            let part = PARTS.iter().position(|l| *l == led).expect("every LED has a part");
            self.file.write_all(&packet(part as u8, colors[led], true))?;
        }
        self.settled = furthest_off(shown, colors).is_none();
        Ok(())
    }

    fn pause(&self) -> Duration {
        // The chip takes at most 9 lasting changes a second, but passing ones much faster.
        Duration::from_millis(if self.passing.is_some() { 50 } else { 115 })
    }

    fn keeps(&self, _: &[Rgb]) -> bool {
        true
    }

    fn settled(&self) -> bool {
        self.settled
    }
}

/// The device node of the supported card's lighting bus.
fn find(buses: &Path) -> Option<PathBuf> {
    let is = |path: PathBuf, want: &str| fs::read_to_string(path).is_ok_and(|s| s.trim() == want);
    fs::read_dir(buses).ok()?.flatten().find_map(|bus| {
        // The entries are links into the tree of the device each bus belongs to.
        let dir = bus.path().canonicalize().ok()?;
        let card = dir.parent()?;
        let ours = is(dir.join("name"), BUS)
            && is(card.join("subsystem_vendor"), CARD.0)
            && is(card.join("subsystem_device"), CARD.1);
        ours.then(|| Path::new("/dev").join(bus.file_name()))
    })
}

/// The LED whose color differs most from the one it shows, unless all are too close to tell.
fn furthest_off(shown: &[Option<Rgb>; LEDS.len()], wanted: &[Rgb; LEDS.len()]) -> Option<usize> {
    const VISIBLE: u16 = 4;
    let off = |led: &usize| match shown[*led] {
        Some(old) => old.iter().zip(wanted[*led]).map(|(a, b)| u16::from(a.abs_diff(b))).max().unwrap_or(0),
        None => u16::MAX,
    };
    (0..LEDS.len()).max_by_key(off).filter(|led| off(led) >= VISIBLE)
}

fn packet(part: u8, [r, g, b]: Rgb, moving: bool) -> Packet {
    let (kind, mode) = if moving { (0x16, 0x00) } else { (0x12, 0x01) };
    let mut out = [0; LEN];
    out[..10].copy_from_slice(&[kind, 0x01, mode, NORMAL_SPEED, BRIGHT, r, g, b, 0, part]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lasting_and_passing_colors_use_their_own_commands() {
        assert_eq!(packet(3, [1, 2, 3], false)[..11], [0x12, 0x01, 0x01, 3, BRIGHT, 1, 2, 3, 0, 3, 0]);
        assert_eq!(packet(0, [1, 2, 3], true)[..11], [0x16, 0x01, 0x00, 3, BRIGHT, 1, 2, 3, 0, 0, 0]);
    }

    #[test]
    fn every_part_has_a_place() {
        assert!(PARTS.iter().all(|led| *led < LEDS.len()));
        assert!((0..LEDS.len()).all(|led| PARTS.contains(&led)));
    }

    #[test]
    fn the_part_that_is_furthest_off_goes_first() {
        let wanted = [[10; 3], [50; 3], [90; 3], [130; 3]];
        assert!(furthest_off(&[None; 4], &wanted).is_some());
        let mut shown = wanted.map(Some);
        assert_eq!(furthest_off(&shown, &wanted), None);
        shown[1] = Some([50, 50, 47]);
        assert_eq!(furthest_off(&shown, &wanted), None, "nobody sees that");
        shown[1] = Some([50, 50, 40]);
        shown[2] = Some([90, 10, 90]);
        assert_eq!(furthest_off(&shown, &wanted), Some(2));
    }

    #[test]
    fn only_the_supported_cards_own_bus_is_used() {
        let root = std::env::temp_dir().join(format!("nos-control-gpu-{}", std::process::id()));
        let buses = root.join("buses");
        fs::create_dir_all(&buses).unwrap();
        let add = |n: u8, name: &str, device: &str| {
            let card = root.join(format!("card{n}"));
            let bus = card.join(format!("i2c-{n}"));
            fs::create_dir_all(&bus).unwrap();
            fs::write(bus.join("name"), format!("{name}\n")).unwrap();
            fs::write(card.join("subsystem_vendor"), "0x1458\n").unwrap();
            fs::write(card.join("subsystem_device"), format!("{device}\n")).unwrap();
            std::os::unix::fs::symlink(&bus, buses.join(format!("i2c-{n}"))).unwrap();
        };
        add(1, "AMDGPU DM i2c hw bus 0", "0x2424");
        add(2, BUS, "0x9999");
        let without = find(&buses);
        add(3, BUS, "0x2424");
        let with = find(&buses);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!((without, with), (None, Some("/dev/i2c-3".into())));
    }
}
