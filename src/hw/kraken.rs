//! NZXT Kraken Elite (2024): pump, fans, coolant temperature and the 640×640 LCD.

use std::io;
use std::time::Duration;

use nusb::MaybeFuture;
use nusb::transfer::{Bulk, Out};

use super::hid::{Hid, REPORT};
use super::lights::{self, Accessory, Nzxt, Turn, take};

pub const VID: u16 = 0x1e71;
pub const PID: u16 = 0x3012;
pub const LCD: u32 = 640;

const BULK_OUT: u8 = 0x02;
const CHUNK: usize = 512 * 1024;
const BUCKETS: u8 = 16;
/// LCD memory, in KiB.
const LCD_MEMORY: usize = 24_320;
/// Largest GIF the LCD can hold, leaving room for the transfer header.
pub const MAX_ASSET: usize = (LCD_MEMORY - 1) * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Pump,
    Fan,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    pub coolant: f32,
    pub pump_rpm: u16,
    pub pump_duty: u8,
    pub fan_rpm: u16,
    pub fan_duty: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panel {
    pub brightness: u8,
    /// Quarter turns clockwise, 0 to 3.
    pub rotation: u8,
}

#[derive(Clone, Copy)]
pub enum Asset {
    Gif = 0x01,
    Rgba = 0x02,
}

pub struct Kraken {
    hid: Hid,
    /// Held while talking to the cooler, which loses commands that arrive in the middle of colors.
    turn: Turn,
    bulk: Option<nusb::Endpoint<Bulk, Out>>,
}

fn failed(what: &str) -> io::Error {
    io::Error::other(format!("the LCD refused to {what}"))
}

impl Kraken {
    pub fn open() -> io::Result<Option<Kraken>> {
        Ok(Hid::open(VID, PID)?.map(|hid| Kraken { hid, turn: Turn::default(), bulk: None }))
    }

    /// The cooler's lights, which take turns with everything else sent to it.
    pub fn lights(&self) -> io::Result<Option<Nzxt>> {
        Nzxt::cooler(VID, PID, self.turn.clone())
    }

    fn request(&mut self, data: &[u8]) -> io::Result<[u8; REPORT]> {
        let _turn = take(&self.turn);
        self.hid.request(data)
    }

    pub fn status(&mut self) -> io::Result<Status> {
        let r = self.request(&[0x74, 0x01])?;
        if r[15] == 0xff && r[16] == 0xff {
            return Err(io::Error::other("the cooler reported an invalid coolant temperature"));
        }
        Ok(Status {
            coolant: f32::from(r[15]) + f32::from(r[16]) / 10.0,
            pump_rpm: u16::from_le_bytes([r[17], r[18]]),
            pump_duty: r[19],
            fan_rpm: u16::from_le_bytes([r[23], r[24]]),
            fan_duty: r[25],
        })
    }

    /// Stores a duty curve on the cooler: one percentage per °C of coolant from 20 to 59. The
    /// cooler follows it by itself, whether or not this app is running.
    pub fn set_curve(&mut self, channel: Channel, duties: &[u8; 40]) -> io::Result<()> {
        let id = match channel {
            Channel::Pump => [0x01, 0x01, 0x00],
            Channel::Fan => [0x02, 0x01, 0x01],
        };
        let mut report = vec![0x72];
        report.extend(id);
        report.extend(duties.map(|d| d.min(100)));
        let _turn = take(&self.turn);
        self.hid.send(&report)?;
        // It is busy for a moment after this, and has no reply of its own. Any other answer will do.
        self.hid.request(&[0x74, 0x01]).map(drop)
    }

    pub fn accessories(&mut self) -> io::Result<Vec<Option<Accessory>>> {
        let _turn = take(&self.turn);
        lights::accessories(&mut self.hid)
    }

    pub fn panel(&mut self) -> io::Result<Panel> {
        let r = self.request(&[0x30, 0x01])?;
        Ok(Panel { brightness: r[24], rotation: r[26] & 3 })
    }

    pub fn set_panel(&mut self, panel: Panel) -> io::Result<()> {
        let _turn = take(&self.turn);
        self.hid.send(&[0x30, 0x02, 0x01, panel.brightness.min(100), 0, 0, 0x01, panel.rotation & 3])
    }

    /// The cooler's built-in coolant temperature screen.
    pub fn show_coolant(&mut self) -> io::Result<()> {
        self.select(0x02, 0)
    }

    /// Returns to the built-in screen and frees all LCD memory.
    pub fn clear_assets(&mut self) -> io::Result<()> {
        self.request(&[0x36, 0x03])?; // abandon any half-finished transfer
        self.show_coolant()?;
        for bucket in 0..BUCKETS {
            self.request(&[0x32, 0x02, bucket])?;
        }
        Ok(())
    }

    /// Uploads `data` into `bucket` at `start` KiB and shows it. The bucket must not be on screen.
    pub fn show_asset(&mut self, kind: Asset, data: &[u8], bucket: u8, start: u16) -> io::Result<()> {
        let mut header = vec![0x12, 0xfa, 0x01, 0xe8, 0xab, 0xcd, 0xef, 0x98, 0x76, 0x54, 0x32, 0x10];
        header.extend([kind as u8, 0, 0, 0]);
        header.extend((data.len() as u32).to_le_bytes());
        let size = asset_kib(data.len());
        if usize::from(start) + size > LCD_MEMORY {
            return Err(io::Error::other("that file is too large for the LCD's memory"));
        }

        self.request(&[0x32, 0x02, bucket])?;
        let [s0, s1] = start.to_le_bytes();
        let [n0, n1] = (size as u16).to_le_bytes();
        let made = self.request(&[0x32, 0x01, bucket, bucket + 1, s0, s1, n0, n1, 0x01])?;
        if made[14] != 0x01 {
            return Err(failed("reserve memory"));
        }
        if self.request(&[0x36, 0x01, bucket])?[14] != 0x01 {
            return Err(failed("start the upload"));
        }
        let sent = self.write_bulk(header).and_then(|()| {
            data.chunks(CHUNK).try_for_each(|chunk| self.write_bulk(chunk.to_vec()))
        });
        if let Err(e) = sent {
            self.bulk = None;
            let _ = self.request(&[0x36, 0x03]);
            return Err(e);
        }
        if self.request(&[0x36, 0x02, bucket])?[14] != 0x01 {
            return Err(failed("finish the upload"));
        }
        self.select(0x04, bucket)
    }

    fn select(&mut self, mode: u8, bucket: u8) -> io::Result<()> {
        if self.request(&[0x38, 0x01, mode, bucket])?[14] != 0x01 {
            return Err(failed("switch screens"));
        }
        Ok(())
    }

    fn write_bulk(&mut self, data: Vec<u8>) -> io::Result<()> {
        if self.bulk.is_none() {
            let device = nusb::list_devices()
                .wait()?
                .find(|d| d.vendor_id() == VID && d.product_id() == PID)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cooler unplugged"))?
                .open()
                .wait()?;
            let interface = device.claim_interface(0).wait()?;
            self.bulk = Some(interface.endpoint::<Bulk, Out>(BULK_OUT)?);
        }
        let endpoint = self.bulk.as_mut().expect("opened above");
        endpoint.transfer_blocking(data.into(), Duration::from_secs(10)).status.map_err(io::Error::other)
    }
}

/// KiB of LCD memory a `len`-byte asset takes, header included.
pub fn asset_kib(len: usize) -> usize {
    (len + 20).div_ceil(1024)
}
