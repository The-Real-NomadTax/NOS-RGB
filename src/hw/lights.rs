//! Lighting on NZXT's 2023-and-later controllers. The Kraken Elite's own ring and radiator fans
//! speak the same protocol as the standalone RGB Controller.

use std::f64::consts::TAU;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::hid::{Hid, REPORT};
use crate::effects::{Place, Rgb};
use crate::stage::Driver;

const MAX_ACCESSORIES: usize = 6;
/// Most LEDs on a channel that can be set one by one, and how many of them fit a report.
const MAX_LEDS: usize = 40;
const LEDS_PER_REPORT: usize = 20;
/// Most LEDs a channel of the cooler takes in one `live` report.
const LIVE_LEDS: usize = 24;

/// The lights of one NZXT device. It has its own connection, apart from the one for speeds and the LCD.
pub struct Nzxt {
    hid: Hid,
    turn: Turn,
    /// Whether it is the cooler, whose firmware ignores the controller's way of setting LEDs one by
    /// one when that comes more than about twice a second.
    cooler: bool,
}

/// Held by whoever is sending to a device that has more than one connection.
pub type Turn = Arc<Mutex<()>>;

pub fn take(turn: &Turn) -> MutexGuard<'_, ()> {
    turn.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Nzxt {
    pub fn open(vid: u16, pid: u16) -> io::Result<Option<Nzxt>> {
        Ok(Hid::open(vid, pid)?.map(|hid| Nzxt { hid, turn: Turn::default(), cooler: false }))
    }

    pub fn cooler(vid: u16, pid: u16, turn: Turn) -> io::Result<Option<Nzxt>> {
        Ok(Hid::open(vid, pid)?.map(|hid| Nzxt { hid, turn, cooler: true }))
    }
}

impl Driver for Nzxt {
    fn set(&mut self, channel: u8, colors: &[Rgb], moving: bool) -> io::Result<()> {
        let _turn = take(&self.turn);
        if self.cooler && takes_live(colors) {
            return self.hid.send_long(&live(channel, colors));
        }
        match uniform(colors) {
            // A mode of its own on the device, which also works for accessories we know nothing about.
            Some(color) if !moving || colors.len() == 1 => self.hid.send(&one_color(channel, color)),
            _ => each_led(channel, colors).iter().try_for_each(|report| self.hid.send(report)),
        }
    }

    fn pause(&self) -> Duration {
        Duration::from_millis(33)
    }

    fn keeps(&self, colors: &[Rgb]) -> bool {
        // The cooler may miss live colors while it takes a picture for its screen.
        uniform(colors).is_some() && !(self.cooler && takes_live(colors))
    }
}

/// Whether the cooler can be sent these with `live`. An accessory we know nothing about has one light.
fn takes_live(colors: &[Rgb]) -> bool {
    (2..=LIVE_LEDS).contains(&colors.len())
}

/// The color all LEDs share, if they do.
pub fn uniform(colors: &[Rgb]) -> Option<Rgb> {
    let first = *colors.first()?;
    colors.iter().all(|c| *c == first).then_some(first)
}

fn one_color(channel: u8, [r, g, b]: Rgb) -> [u8; REPORT] {
    let mask = 1u8 << channel;
    let mut out = [0; REPORT];
    out[..10].copy_from_slice(&[0x2a, 0x04, mask, mask, 0x00, 0x32, 0x00, g, r, b]);
    out[55..60].copy_from_slice(&[0x00, 0x01, 0x00, 0x08, 0x03]);
    out
}

/// The colors, in up to two reports, and one that shows them.
fn each_led(channel: u8, colors: &[Rgb]) -> Vec<[u8; REPORT]> {
    let mask = 1u8 << channel;
    let mut reports = Vec::with_capacity(3);
    for (group, colors) in colors[..colors.len().min(MAX_LEDS)].chunks(LEDS_PER_REPORT).enumerate() {
        let mut out = [0; REPORT];
        out[..3].copy_from_slice(&[0x22, 0x10 | group as u8, mask]);
        for (slot, [r, g, b]) in out[4..].chunks_exact_mut(3).zip(colors) {
            slot.copy_from_slice(&[*g, *r, *b]);
        }
        reports.push(out);
    }
    let mut show = [0; REPORT];
    show[..16].copy_from_slice(&[0x22, 0xa0, mask, 0, 0x01, 0, 0, 0x28, 0, 0, 0x80, 0, 0x32, 0, 0, 0x01]);
    reports.push(show);
    reports
}

/// All of a cooler channel's colors, shown at once. It is what NZXT's own software sends for live
/// colors, as recorded in https://github.com/liquidctl/liquidctl/pull/882#issuecomment-6050318286.
fn live(channel: u8, colors: &[Rgb]) -> Vec<u8> {
    let mask = 1u8 << channel;
    let mut out = vec![0; 4 + LIVE_LEDS * 3];
    out[..4].copy_from_slice(&[0x26, 0x14, mask, mask]);
    for (slot, [r, g, b]) in out[4..].chunks_exact_mut(3).zip(colors) {
        slot.copy_from_slice(&[*g, *r, *b]);
    }
    out
}

/// What is connected to a lighting channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Accessory {
    pub name: String,
    pub leds: Vec<Place>,
}

/// The accessories on each lighting channel; `None` where nothing is connected.
pub fn accessories(hid: &mut Hid) -> io::Result<Vec<Option<Accessory>>> {
    Ok(parse_accessories(&hid.request(&[0x20, 0x03])?))
}

fn parse_accessories(report: &[u8; REPORT]) -> Vec<Option<Accessory>> {
    report[15..]
        .chunks_exact(MAX_ACCESSORIES)
        .take(usize::from(report[14]))
        .map(|ids| {
            let count = ids.iter().take_while(|id| **id != 0).count();
            let name = match count {
                0 => return None,
                1 => accessory_name(ids[0]),
                n => format!("{} ×{n}", accessory_name(ids[0])),
            };
            Some(Accessory { name, leds: arrange(&ids[..count]) })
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

/// How an accessory's LEDs are laid out: how many rings or strips, and the LEDs in each.
enum Shape {
    Rings(usize, usize),
    Strip(usize),
}

fn shape(id: u8) -> Option<Shape> {
    Some(match id {
        0x01 | 0x04 | 0x0a => Shape::Strip(10),
        0x05 => Shape::Strip(8),
        0x06 => Shape::Strip(6),
        0x08 => Shape::Strip(14),
        0x09 => Shape::Strip(15),
        0x11 => Shape::Strip(1),
        0x02 | 0x0b | 0x0c | 0x10 | 0x17..=0x19 => Shape::Rings(1, 8),
        0x13 | 0x14 => Shape::Rings(1, 18),
        0x15 | 0x16 => Shape::Rings(1, 20),
        0x1c => Shape::Rings(2, 8),
        0x1d | 0x1f => Shape::Rings(3, 8),
        0x1e => Shape::Rings(1, 24),
        _ => return None,
    })
}

/// Places a channel's LEDs side by side across the canvas. A channel with an unknown accessory, or
/// more LEDs than can be set one by one, becomes a single light.
fn arrange(ids: &[u8]) -> Vec<Place> {
    let single = vec![[0.5, 0.5]];
    let Some(shapes) = ids.iter().map(|id| shape(*id)).collect::<Option<Vec<_>>>() else { return single };
    let width: usize = shapes.iter().map(|s| if let Shape::Rings(n, _) = s { *n } else { 1 }).sum();
    let mut leds = Vec::new();
    let mut left = 0.0;
    for shape in shapes {
        match shape {
            Shape::Rings(rings, count) => {
                for _ in 0..rings {
                    leds.extend((0..count).map(|i| {
                        // From the top, clockwise.
                        let (sin, cos) = (i as f64 / count as f64 * TAU).sin_cos();
                        [(left + 0.5 + sin / 2.0) / width as f64, 0.5 - cos / 2.0]
                    }));
                    left += 1.0;
                }
            }
            Shape::Strip(count) => {
                leds.extend((0..count).map(|i| [(left + (i as f64 + 0.5) / count as f64) / width as f64, 0.5]));
                left += 1.0;
            }
        }
    }
    if leds.len() > MAX_LEDS { single } else { leds }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_accessories_both_real_devices_report() {
        let found = |report: &[u8; REPORT]| -> Vec<_> {
            parse_accessories(report).into_iter().map(|a| a.map(|a| (a.name, a.leds.len()))).collect()
        };
        let mut kraken = [0u8; REPORT];
        kraken[14] = 2;
        kraken[15] = 0x1e;
        kraken[21] = 0x1d;
        assert_eq!(found(&kraken), [Some(("Pump ring".into(), 24)), Some(("F360 RGB Core".into(), 24))]);

        let mut controller = [0u8; REPORT];
        controller[14] = 3;
        controller[15] = 0x13;
        controller[21] = 0x18;
        controller[22] = 0x18;
        assert_eq!(
            found(&controller),
            [Some(("F120 RGB".into(), 18)), Some(("F140 RGB Core ×2".into(), 16)), None]
        );
    }

    #[test]
    fn leds_stay_on_the_canvas_and_fans_sit_side_by_side() {
        for ids in [&[0x1e][..], &[0x1d], &[0x18, 0x18], &[0x04, 0x13]] {
            let leds = arrange(ids);
            assert!(leds.len() > 1);
            assert!(leds.iter().flatten().all(|v| (-1e-9..=1.0 + 1e-9).contains(v)), "{ids:x?}");
        }
        let three = arrange(&[0x1d]);
        assert!(three[..8].iter().all(|p| p[0] < 0.34) && three[16..].iter().all(|p| p[0] > 0.66));
        assert_eq!(arrange(&[0x77]).len(), 1, "unknown");
        assert_eq!(arrange(&[0x13; 3]).len(), 1, "too many");
    }

    #[test]
    fn one_color_is_grb_with_the_footer_in_place() {
        let r = one_color(1, [1, 2, 3]);
        assert_eq!(r[..10], [0x2a, 0x04, 2, 2, 0, 0x32, 0, 2, 1, 3]);
        assert_eq!(r[55..60], [0, 1, 0, 8, 3]);
    }

    #[test]
    fn the_cooler_takes_all_colors_in_one_report() {
        let colors: Vec<Rgb> = (0..24).map(|i| [i, 100, 200]).collect();
        let r = live(1, &colors);
        assert_eq!(r.len(), 76);
        assert_eq!(r[..7], [0x26, 0x14, 2, 2, 100, 0, 200]);
        assert_eq!(r[73..], [100, 23, 200]);
        assert!(takes_live(&colors) && !takes_live(&colors[..1]) && !takes_live(&[[0; 3]; 25]));
        assert!(live(0, &colors[..8])[28..].iter().all(|b| *b == 0));
    }

    #[test]
    fn separate_colors_take_a_report_per_twenty_and_one_to_show_them() {
        let colors: Vec<Rgb> = (0..24).map(|i| [i, 100, 200]).collect();
        let r = each_led(2, &colors);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0][..7], [0x22, 0x10, 4, 0, 100, 0, 200]);
        assert_eq!(r[1][..7], [0x22, 0x11, 4, 0, 100, 20, 200]);
        assert!(r[1][16..].iter().all(|b| *b == 0));
        assert_eq!(r[2][..3], [0x22, 0xa0, 4]);
        assert_eq!(each_led(0, &colors[..18]).len(), 2);
    }
}
