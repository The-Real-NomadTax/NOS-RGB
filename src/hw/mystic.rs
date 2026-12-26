//! The motherboard's own RGB headers: MSI Mystic Light on 800-series boards.
//!
//! One 290-byte feature report holds a 16-byte row for every header, so changing one header means
//! sending the others along unchanged. The chip runs the effects itself. Nothing is saved to its
//! flash; the app sends the settings again when it starts.

use std::io;
use std::thread::sleep;
use std::time::Duration;

use super::hid::Hid;
use super::lights::{Effect, Light, Rgb};

const VID: u16 = 0x0db0;
const PID: u16 = 0x0076;

const REPORT_ID: u8 = 0x50;
const LEN: usize = 290;
const ROW: usize = 16;
/// LEDs lit on a header by effects that treat them all alike, enough for a long chain of fans.
const MOST_LEDS: u8 = 120;
/// LEDs a moving effect is spread over, which is the chip's own default. More would leave a single
/// fan showing only a sliver of it.
const SPREAD_LEDS: u8 = 30;
/// Full brightness, with our colors instead of the chip's rainbow.
const OWN_COLORS: u8 = 0x20;
const BRIGHT: u8 = 5 << 2;
const REVERSE: u8 = 0x40;

/// Headers in row order: name and the label printed on the board.
pub const HEADERS: [(&str, &str); 4] = [
    ("ARGB header 1", "JARGB_V2_1"),
    ("ARGB header 2", "JARGB_V2_2"),
    ("ARGB header 3", "JARGB_V2_3"),
    ("ARGB fan header", "JAF_1"),
];

type Report = [u8; LEN];

pub struct Mystic {
    hid: Hid,
    report: Report,
    /// Headers already switched to plain ARGB signalling.
    ready: [bool; HEADERS.len()],
}

impl Mystic {
    pub fn open() -> io::Result<Option<Mystic>> {
        let Some(mut hid) = Hid::open(VID, PID)? else { return Ok(None) };
        let mut report = [0; LEN];
        report[0] = REPORT_ID;
        hid.get_feature(&mut report)?;
        if report[0] != REPORT_ID {
            return Err(io::Error::other("the motherboard's lighting chip sent an unexpected reply"));
        }
        report[LEN - 1] = 0; // Don't save to flash.
        Ok(Some(Mystic { hid, report, ready: Default::default() }))
    }

    /// Shows `light` on a header.
    pub fn set_light(&mut self, header: usize, light: &Light) -> io::Result<()> {
        if header >= HEADERS.len() {
            return Ok(());
        }
        if !self.ready[header] {
            if self.ready == [false; HEADERS.len()] {
                self.switch_on()?;
            }
            // NZXT and most other fans don't speak the headers' newer "Gen2" protocol.
            self.command(&[0x01, 0x84, 0, 0, 0, 0, header as u8, 0])?;
            self.ready[header] = true;
        }
        write_row(&mut self.report, header, light);
        self.hid.set_feature(&self.report)?;
        // The chip takes about this long to act on a report.
        sleep(Duration::from_millis(90));
        Ok(())
    }

    /// What the chip holds for each header.
    #[cfg(test)]
    pub fn rows(&self) -> Vec<Vec<u8>> {
        self.report[1..].chunks(ROW).take(HEADERS.len()).map(<[u8]>::to_vec).collect()
    }

    /// Puts back rows from an earlier `rows`.
    #[cfg(test)]
    pub fn restore(&mut self, rows: &[Vec<u8>]) -> io::Result<()> {
        self.report[1..].chunks_mut(ROW).zip(rows).for_each(|(row, old)| row.copy_from_slice(old));
        self.hid.set_feature(&self.report)
    }

    /// Turns the chip's master switch on if it is off.
    fn switch_on(&mut self) -> io::Result<()> {
        if self.command(&[0x01, 0xba])?.is_some_and(|r| r[1] == 0x5a && r[6] == 0) {
            self.command(&[0x01, 0xbb, 0, 0, 0, 0, 1])?;
        }
        Ok(())
    }

    /// Sends a command. Not every firmware answers every one, so silence is fine.
    fn command(&mut self, data: &[u8]) -> io::Result<Option<[u8; super::hid::REPORT]>> {
        self.hid.send_and_listen(data, Duration::from_millis(50))
    }
}

/// The chip's closest match for an effect, and the colors it takes; `None` leaves them to its own
/// rainbow.
fn translate(effect: Effect, colors: &[Rgb]) -> (u8, Option<Vec<Rgb>>) {
    let first = colors.first().copied().unwrap_or_default();
    match effect {
        Effect::Off => (0x00, Some(vec![[0; 3]])),
        Effect::Static => (0x02, Some(vec![first])),
        Effect::Breathing | Effect::Fading | Effect::Pulse => (0x04, Some(vec![first])),
        Effect::Candle => (0x03, Some(vec![first, first.map(|c| c / 3)])),
        Effect::StarryNight => (0x06, Some(vec![first])),
        Effect::Marquee => (0x08, Some(colors.iter().copied().take(4).collect())),
        Effect::Alternating => (0x01, Some(colors.to_vec())),
        Effect::SpectrumWave | Effect::RainbowFlow | Effect::SuperRainbow => (0x01, None),
        Effect::RainbowPulse => (0x05, None),
    }
}

fn write_row(report: &mut Report, header: usize, light: &Light) {
    let mut light = light.clone();
    light.normalize();
    let (mode, colors) = translate(light.effect, &light.colors);
    let row = &mut report[1 + header * ROW..][..ROW];

    row[0] = mode;
    let mut option = BRIGHT | [0, 0, 1, 2, 2][usize::from(light.speed.min(4))];
    let mut count = 1;
    if let Some(colors) = &colors {
        option |= OWN_COLORS;
        count = colors.len();
        for i in 0..4 {
            row[1 + i * 3..][..3].copy_from_slice(&colors[i.min(count - 1)]);
        }
    }
    if light.reverse && light.effect.directional() {
        option |= REVERSE;
    }
    row[13] = count as u8 - 1;
    row[14] = option;
    let moving = matches!(mode, 0x01 | 0x03 | 0x05 | 0x08);
    row[15] = if moving { SPREAD_LEDS } else { MOST_LEDS };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(effect: Effect, colors: &[Rgb]) -> Light {
        Light { effect, colors: colors.to_vec(), speed: 4, reverse: true }
    }

    #[test]
    fn a_header_changes_only_its_own_row() {
        let mut r = [0xaa; LEN];
        write_row(&mut r, 1, &light(Effect::Static, &[[1, 2, 3]]));
        assert_eq!(r[17..33], [0x02, 1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3, 0, 0x36, MOST_LEDS]);
        assert!(r[..17].iter().chain(&r[33..]).all(|b| *b == 0xaa));
    }

    #[test]
    fn rainbows_use_the_chips_colors_and_can_run_backwards() {
        let mut r = [0; LEN];
        write_row(&mut r, 3, &light(Effect::RainbowFlow, &[[9; 3]]));
        assert_eq!((r[49], r[62], r[63], r[64]), (0x01, 0, REVERSE | BRIGHT | 2, SPREAD_LEDS));
    }

    #[test]
    fn every_effect_fits_a_row() {
        for effect in Effect::ALL {
            let mut r = [0; LEN];
            write_row(&mut r, 0, &light(effect, &[[7; 3]; 8]));
            assert!(r[1] <= 0x08 && r[14] <= 3, "{effect:?}");
            assert!(r[17..].iter().all(|b| *b == 0), "{effect:?} stays in its row");
        }
    }
}
