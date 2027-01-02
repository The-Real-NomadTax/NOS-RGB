//! The motherboard's own RGB headers: MSI Mystic Light on 800-series boards.
//!
//! One 290-byte feature report holds a 16-byte row for every header, so changing one header means
//! sending the others along unchanged. A row either gives the whole header one color, or puts it in
//! direct mode, where a second report sets its LEDs one by one. Nothing is saved to the chip's
//! flash; the app sends the colors again when it starts.

use std::io;
use std::time::{Duration, Instant};

use super::hid::Hid;
use super::lights::uniform;
use crate::effects::{Place, Rgb};
use crate::stage::Driver;

const VID: u16 = 0x0db0;
const PID: u16 = 0x0076;

const REPORT_ID: u8 = 0x50;
const LEN: usize = 290;
const ROW: usize = 16;
/// The row for everything driven together, after those of the headers and the board's own LEDs.
const TOGETHER: usize = 17;
/// LEDs lit on a header whose number of LEDs isn't known, enough for a long chain of fans.
const ENOUGH: u8 = 120;
/// The chip's one-color effect, at full brightness, with our colors instead of its rainbow.
const STATIC: u8 = 0x02;
const OWN_COLORS: u8 = 0x20;
const BRIGHT: u8 = 5 << 2;
/// Rows for direct mode, without the number of LEDs at the end.
const DIRECT: [u8; ROW - 1] = [0x09, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x03, 0x15];
const DIRECT_TOGETHER: [u8; ROW] = [0x09, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x03, 0x95, 0x1e];
/// How long the chip needs after switching to direct mode, and to act on the rows.
const SWITCH: Duration = Duration::from_millis(20);
const SETTLE: Duration = Duration::from_millis(100);
/// Shortest time between frames with separate LEDs.
const FRAME: Duration = Duration::from_millis(33);
/// How often moving one-color headers change while another header has separate LEDs, as every change
/// to the rows holds those up.
const ASIDE: Duration = Duration::from_secs(1);

/// The report with a header's separate colors. The chip declares it with room for the most LEDs, and
/// other software sends all of that, but its USB link carries only 8 bytes a millisecond. It also
/// takes reports that end after the last LED, which makes 8 LEDs take 5 ms instead of 91.
const LEDS_ID: u8 = 0x51;
const LEDS_START: usize = 7;
/// Most LEDs on a header that can be set one by one.
pub const MAX_LEDS: u8 = 240;

/// How the second report names each header, in row order.
const PORTS: [[u8; 2]; HEADERS.len()] = [[0x04, 0], [0x04, 1], [0x04, 2], [0x08, 0]];

/// Headers in row order: name and the label printed on the board.
pub const HEADERS: [(&str, &str); 4] = [
    ("ARGB header 1", "JARGB_V2_1"),
    ("ARGB header 2", "JARGB_V2_2"),
    ("ARGB header 3", "JARGB_V2_3"),
    ("ARGB fan header", "JAF_1"),
];

type Report = [u8; LEN];

/// Where a header's LEDs are on the canvas: in a line, as the board can't tell what is plugged in.
pub fn strip(count: u8) -> Vec<Place> {
    let count = count.clamp(1, MAX_LEDS);
    (0..count).map(|i| [(f64::from(i) + 0.5) / f64::from(count), 0.5]).collect()
}

pub struct Mystic {
    hid: Hid,
    report: Report,
    /// Headers already switched to plain ARGB signalling.
    ready: [bool; HEADERS.len()],
    /// The separate colors of each header in direct mode.
    leds: [Option<Vec<u8>>; HEADERS.len()],
    /// What the next flush has to send.
    rows_changed: bool,
    leds_changed: [bool; HEADERS.len()],
    /// Whether the rows can't wait, and whether they switch a header to direct mode.
    urgent: bool,
    switching: bool,
    rows_sent: Option<Instant>,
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
        Ok(Some(Mystic {
            hid,
            report,
            ready: Default::default(),
            leds: Default::default(),
            rows_changed: false,
            leds_changed: Default::default(),
            urgent: false,
            switching: false,
            rows_sent: None,
        }))
    }

    /// Switches a header to plain ARGB signalling the first time it is used.
    fn prepare(&mut self, header: usize) -> io::Result<()> {
        if !self.ready[header] {
            if self.ready == [false; HEADERS.len()] {
                self.switch_on()?;
            }
            // NZXT and most other fans don't speak the headers' newer "Gen2" protocol.
            self.command(&[0x01, 0x84, 0, 0, 0, 0, header as u8, 0])?;
            self.ready[header] = true;
            self.rows_changed = true;
            self.urgent = true;
        }
        Ok(())
    }

    fn any_direct(&self) -> bool {
        self.leds.iter().any(Option::is_some)
    }

    /// Returns whether that changed anything.
    fn write_row(&mut self, row: usize, data: [u8; ROW]) -> bool {
        let old = &mut self.report[1 + row * ROW..][..ROW];
        let changed = old != data;
        old.copy_from_slice(&data);
        self.rows_changed |= changed;
        changed
    }

    /// What the chip holds for each header, and for the board's other lights.
    #[cfg(test)]
    pub fn rows(&self) -> Vec<Vec<u8>> {
        self.report[1..].as_chunks::<ROW>().0.iter().map(|row| row.to_vec()).collect()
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

impl Driver for Mystic {
    fn set(&mut self, header: u8, colors: &[Rgb], moving: bool) -> io::Result<()> {
        let header = usize::from(header);
        let colors = &colors[..colors.len().min(MAX_LEDS.into())];
        let (true, Some(first)) = (header < HEADERS.len(), colors.first()) else { return Ok(()) };
        self.prepare(header)?;
        // One color for all needs no direct mode, and a single report then covers every header. An
        // effect that is only briefly even stays in direct mode, as switching takes time.
        let direct = uniform(colors).is_none() || moving && self.leds[header].is_some() && colors.len() > 1;
        if direct {
            self.write_row(TOGETHER, DIRECT_TOGETHER);
            // A new number of LEDs can't wait either.
            self.urgent |= self.write_row(header, direct_row(colors.len() as u8));
        } else {
            self.write_row(header, static_row(*first, if colors.len() == 1 { ENOUGH } else { colors.len() as u8 }));
        }
        self.switching |= direct && self.leds[header].is_none();
        self.urgent |= self.switching || !moving;
        self.leds[header] = direct.then(|| each_led(header, colors));
        self.leds_changed[header] = direct;
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        let due = self.urgent || !self.any_direct() || self.rows_sent.is_none_or(|at| at.elapsed() >= ASIDE);
        if self.rows_changed && due {
            self.hid.set_feature(&self.report)?;
            self.rows_changed = false;
            self.rows_sent = Some(Instant::now());
            // Headers in direct mode want their colors again after this.
            self.leds_changed = self.leds.each_ref().map(Option::is_some);
            if self.switching {
                std::thread::sleep(SWITCH);
            }
        }
        (self.urgent, self.switching) = (false, false);
        for (leds, changed) in self.leds.iter().zip(&mut self.leds_changed) {
            if let (Some(leds), true) = (leds, std::mem::take(changed)) {
                self.hid.set_feature(leds)?;
            }
        }
        Ok(())
    }

    fn pause(&self) -> Duration {
        if self.any_direct() { FRAME } else { SETTLE }
    }

    fn keeps(&self, _: &[Rgb]) -> bool {
        true
    }
}

fn static_row(color: Rgb, count: u8) -> [u8; ROW] {
    let mut row = [0; ROW];
    row[0] = STATIC;
    row[1..13].copy_from_slice([color; 4].as_flattened());
    row[14..].copy_from_slice(&[OWN_COLORS | BRIGHT, count]);
    row
}

fn direct_row(count: u8) -> [u8; ROW] {
    let mut row = [count; ROW];
    row[..ROW - 1].copy_from_slice(&DIRECT);
    row
}

/// The colors of a header's LEDs, in red, green, blue order.
fn each_led(header: usize, colors: &[Rgb]) -> Vec<u8> {
    let [kind, port] = PORTS[header];
    let start: [u8; LEDS_START] = [LEDS_ID, 0x09, kind, port, 0, 0, colors.len() as u8];
    [&start, colors.as_flattened()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_say_one_color_or_direct_mode_and_how_many_leds() {
        assert_eq!(static_row([1, 2, 3], ENOUGH), [0x02, 1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3, 0, 0x34, 120]);
        let row = direct_row(36);
        assert_eq!((row[0], row[13], row[14], row[15]), (0x09, 0x03, 0x15, 36));
        assert_eq!(1 + (TOGETHER + 1) * ROW + 1, LEN, "the last row ends right before the save flag");
    }

    #[test]
    fn separate_colors_are_rgb_after_the_header_and_end_with_the_last_led() {
        let colors: Vec<Rgb> = (0..36).map(|i| [i, 100, 200]).collect();
        let r = each_led(1, &colors);
        assert_eq!(r.len(), 7 + 36 * 3);
        assert_eq!(each_led(1, &[[0; 3]; 240]).len(), 727, "the size the chip declares for this report");
        assert_eq!(r[..13], [0x51, 0x09, 0x04, 1, 0, 0, 36, 0, 100, 200, 1, 100, 200]);
        let starts = [0, 1, 2, 3].map(|h| each_led(h, &[[0; 3]; 240])[2..7].to_vec());
        assert_eq!(starts, [[4, 0, 0, 0, 240], [4, 1, 0, 0, 240], [4, 2, 0, 0, 240], [8, 0, 0, 0, 240]]);
    }

    #[test]
    fn a_strip_fills_the_canvas_and_one_led_sits_in_the_middle() {
        assert_eq!(strip(1), [[0.5, 0.5]]);
        assert_eq!(strip(0), strip(1));
        assert_eq!(strip(255).len(), 240);
        assert_eq!(strip(4), [[0.125, 0.5], [0.375, 0.5], [0.625, 0.5], [0.875, 0.5]]);
    }
}
