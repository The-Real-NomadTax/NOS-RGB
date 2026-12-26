//! Lighting on NZXT's 2023-and-later controllers. The Kraken Elite's own ring and radiator fans
//! speak the same protocol as the standalone RGB Controller.

use std::io;

use serde::{Deserialize, Serialize};

use super::hid::{Hid, REPORT};

pub type Rgb = [u8; 3];

const MAX_ACCESSORIES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Off,
    Static,
    Breathing,
    Fading,
    Pulse,
    Alternating,
    Marquee,
    StarryNight,
    Candle,
    SpectrumWave,
    RainbowFlow,
    SuperRainbow,
    RainbowPulse,
}

/// Slowest to fastest, little endian.
type Speeds = [u16; 5];
const STEADY: Speeds = [0x32; 5];
const RAINBOW: Speeds = [0x15e, 0x12c, 0xfa, 0x96, 0x50];
const TWINKLE: Speeds = [0x19, 0x14, 0x0f, 0x07, 0x04];

impl Effect {
    pub const ALL: [Effect; 13] = [
        Effect::Static,
        Effect::Breathing,
        Effect::Fading,
        Effect::Pulse,
        Effect::Alternating,
        Effect::Marquee,
        Effect::StarryNight,
        Effect::Candle,
        Effect::SpectrumWave,
        Effect::RainbowFlow,
        Effect::SuperRainbow,
        Effect::RainbowPulse,
        Effect::Off,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Effect::Off => "Off",
            Effect::Static => "Static",
            Effect::Breathing => "Breathing",
            Effect::Fading => "Fading",
            Effect::Pulse => "Pulse",
            Effect::Alternating => "Alternating",
            Effect::Marquee => "Marquee",
            Effect::StarryNight => "Starry night",
            Effect::Candle => "Candle",
            Effect::SpectrumWave => "Spectrum wave",
            Effect::RainbowFlow => "Rainbow flow",
            Effect::SuperRainbow => "Super rainbow",
            Effect::RainbowPulse => "Rainbow pulse",
        }
    }

    /// Fewest and most colors the effect takes.
    pub fn colors(self) -> (usize, usize) {
        match self {
            Effect::Static | Effect::Pulse | Effect::StarryNight | Effect::Candle => (1, 1),
            Effect::Breathing | Effect::Fading | Effect::Marquee => (1, 8),
            Effect::Alternating => (2, 2),
            _ => (0, 0),
        }
    }

    pub fn animated(self) -> bool {
        self.wire().1 != STEADY
    }

    pub fn directional(self) -> bool {
        matches!(
            self,
            Effect::Marquee | Effect::SpectrumWave | Effect::RainbowFlow | Effect::SuperRainbow | Effect::RainbowPulse
        )
    }

    /// Mode byte, speed table and mode modifier.
    fn wire(self) -> (u8, Speeds, u8) {
        match self {
            Effect::Off | Effect::Static => (0x00, STEADY, 0x00),
            Effect::Fading => (0x01, [0x50, 0x3c, 0x28, 0x14, 0x0a], 0x08),
            Effect::SpectrumWave => (0x02, RAINBOW, 0x00),
            Effect::Marquee => (0x04, RAINBOW, 0x00),
            Effect::Alternating => (0x05, [0x640, 0x514, 0x3e8, 0x320, 0x258], 0x00),
            Effect::Pulse => (0x06, TWINKLE, 0x08),
            Effect::Breathing => (0x07, [0x28, 0x1e, 0x14, 0x0a, 0x04], 0x08),
            Effect::Candle => (0x08, STEADY, 0x00),
            Effect::StarryNight => (0x09, TWINKLE, 0x00),
            Effect::RainbowFlow => (0x0b, RAINBOW, 0x00),
            Effect::SuperRainbow => (0x0c, RAINBOW, 0x00),
            Effect::RainbowPulse => (0x0d, RAINBOW, 0x00),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Light {
    pub effect: Effect,
    pub colors: Vec<Rgb>,
    /// 0 (slowest) to 4 (fastest).
    pub speed: u8,
    pub reverse: bool,
}

impl Default for Light {
    fn default() -> Self {
        Light { effect: Effect::Static, colors: vec![[0x7c, 0x3a, 0xed]], speed: 2, reverse: false }
    }
}

impl Light {
    /// Brings the color list within what the effect accepts.
    pub fn normalize(&mut self) {
        const EXTRA: Rgb = [0x06, 0xb6, 0xd4];
        let (min, max) = self.effect.colors();
        while self.colors.len() < min.max(1) {
            self.colors.push(EXTRA);
        }
        // Keep the colors while a rainbow or "off" is selected, so switching back restores them.
        if max > 0 {
            self.colors.truncate(max);
        }
    }

    /// The effect report for zero-based `channel`.
    pub fn report(&self, channel: u8) -> [u8; REPORT] {
        let mut light = self.clone();
        light.normalize();
        let (mode, speeds, modifier) = light.effect.wire();
        let colors: &[Rgb] = if light.effect.colors().1 == 0 { &[[0; 3]] } else { &light.colors };
        let mask = 1u8 << channel;

        let mut out = [0u8; REPORT];
        out[..5].copy_from_slice(&[0x2a, 0x04, mask, mask, mode]);
        out[5..7].copy_from_slice(&speeds[usize::from(light.speed.min(4))].to_le_bytes());
        for (slot, [r, g, b]) in out[7..55].chunks_exact_mut(3).zip(colors) {
            slot.copy_from_slice(&[*g, *r, *b]);
        }
        let reverse = if light.reverse && light.effect.directional() { 0x02 } else { 0x00 };
        out[55..60].copy_from_slice(&[reverse, colors.len() as u8, modifier, 0x08, 0x03]);
        out
    }
}

/// Name of the first accessory on each lighting channel; `None` where nothing is connected.
pub fn accessories(hid: &mut Hid) -> io::Result<Vec<Option<String>>> {
    Ok(parse_accessories(&hid.request(&[0x20, 0x03])?))
}

fn parse_accessories(report: &[u8; REPORT]) -> Vec<Option<String>> {
    report[15..]
        .chunks_exact(MAX_ACCESSORIES)
        .take(usize::from(report[14]))
        .map(|ids| {
            let count = ids.iter().take_while(|id| **id != 0).count();
            match count {
                0 => None,
                1 => Some(accessory_name(ids[0])),
                n => Some(format!("{} ×{n}", accessory_name(ids[0]))),
            }
        })
        .collect()
}

fn accessory_name(id: u8) -> String {
    match id {
        0x01 => "HUE+ strip",
        0x02 => "AER RGB 1",
        0x04..=0x06 => "HUE 2 strip",
        0x07 | 0x08 => "Cable comb",
        0x09 | 0x0a => "Underglow",
        0x0b => "AER RGB 2 120mm",
        0x0c => "AER RGB 2 140mm",
        0x10 => "Pump ring",
        0x11 => "Pump logo",
        0x13 => "F120 RGB",
        0x14 => "F140 RGB",
        0x15 => "F120 RGB Duo",
        0x16 => "F140 RGB Duo",
        0x17 | 0x19 => "F120 RGB Core",
        0x18 => "F140 RGB Core",
        0x1b | 0x1c => "F240/F280 RGB Core",
        0x1d => "F360 RGB Core",
        0x1e => "Pump ring",
        0x1f => "F420 RGB",
        other => return format!("Accessory {other:#04x}"),
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_accessories_both_real_devices_report() {
        let mut kraken = [0u8; REPORT];
        kraken[14] = 2;
        kraken[15] = 0x1e;
        kraken[21] = 0x1d;
        assert_eq!(parse_accessories(&kraken), [Some("Pump ring".into()), Some("F360 RGB Core".into())]);

        let mut controller = [0u8; REPORT];
        controller[14] = 3;
        controller[15] = 0x13;
        controller[21] = 0x18;
        controller[22] = 0x18;
        assert_eq!(
            parse_accessories(&controller),
            [Some("F120 RGB".into()), Some("F140 RGB Core ×2".into()), None]
        );
    }

    #[test]
    fn static_report_is_grb_with_the_footer_in_place() {
        let light = Light { effect: Effect::Static, colors: vec![[1, 2, 3]], speed: 2, reverse: true };
        let r = light.report(1);
        assert_eq!(r[..10], [0x2a, 0x04, 2, 2, 0, 0x32, 0, 2, 1, 3]);
        assert_eq!(r[55..60], [0, 1, 0, 8, 3], "static ignores direction");
    }

    #[test]
    fn every_effect_fits_and_carries_its_color_count() {
        for effect in Effect::ALL {
            let light = Light { effect, colors: vec![[9; 3]; 12], speed: 9, reverse: true };
            let r = light.report(0);
            assert_eq!(usize::from(r[56]), effect.colors().1.max(1), "{effect:?}");
        }
    }
}
