//! The alienheads on an Alienware AW520H headset, which share one color.
//!
//! Worked out from what Alienware Command Center sends. Only that one command is used: the headset
//! takes its firmware over USB too, so nothing else is ever tried on it. Nothing is saved to the
//! headset; the app sends the color again when it starts or the headset is plugged back in.

use std::io;
use std::time::Duration;

use super::hid::Hid;
use crate::effects::{Place, Rgb};
use crate::stage::Driver;

const VID: u16 = 0x413c;
const PID: u16 = 0xa519;
/// The report's number and the 61 bytes the headset declares for it.
const LEN: usize = 62;
pub const LEDS: [Place; 1] = [[0.5, 0.5]];

pub struct Headset {
    hid: Hid,
    shown: Option<Rgb>,
}

impl Headset {
    pub fn open() -> io::Result<Option<Headset>> {
        Ok(Hid::open(VID, PID)?.map(|hid| Headset { hid, shown: None }))
    }
}

impl Driver for Headset {
    fn set(&mut self, _: u8, colors: &[Rgb], _: bool) -> io::Result<()> {
        let Some(color) = colors.first() else { return Ok(()) };
        if self.shown == Some(*color) {
            return self.hid.check();
        }
        self.hid.send_long(&packet(*color))?;
        self.shown = Some(*color);
        Ok(())
    }

    fn pause(&self) -> Duration {
        // Command Center sends colors up to 14 times a second.
        Duration::from_millis(70)
    }

    /// The headset does keep its color, but asking for it again is how unplugging gets noticed.
    fn keeps(&self, _: &[Rgb]) -> bool {
        false
    }
}

fn packet([r, g, b]: Rgb) -> [u8; LEN] {
    let mut out = [0; LEN];
    out[..11].copy_from_slice(&[0x06, 0x40, 0x10, 0x0c, 0x00, 0x01, 0x64, 0x00, r, g, b]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_is_sent_as_command_center_does() {
        let out = packet([0x0a, 0x78, 0xff]);
        assert_eq!(out[..11], [0x06, 0x40, 0x10, 0x0c, 0x00, 0x01, 0x64, 0x00, 0x0a, 0x78, 0xff]);
        assert!(out[11..].iter().all(|b| *b == 0));
    }
}
