//! HID++ 2.0, the protocol of Logitech's devices. A device has features, each with functions of its
//! own, and tells which ones it has. It also reports things by itself.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use super::hid::Hid;

const LONG: u8 = 0x11;
const LEN: usize = 20;
/// Where the kernel's name for a device has its HID++ reports: a long report of a vendor's own kind.
const LONG_REPORT: [u8; 2] = [0x85, LONG];
/// What answers carry in place of a feature when something is wrong: the device itself, and the
/// receiver when it can't reach the device.
const ERROR: u8 = 0xff;
const UNREACHABLE: u8 = 0x8f;
const BUSY: u8 = 8;
const ROOT: u8 = 0;
const TIMEOUT: Duration = Duration::from_millis(400);

pub type Data = [u8; 16];

/// Something the device told by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub feature: u8,
    pub kind: u8,
    pub data: Data,
}

enum Reply {
    Answer(Data),
    Failed(u8),
    Unreachable,
    Event(Event),
    Other,
}

pub struct Hidpp {
    hid: Hid,
    /// Which device is meant, for receivers that serve several.
    index: u8,
    /// Marks our own questions, so that answers to other programs are told apart.
    mark: u8,
    events: Vec<Event>,
}

/// Whether a device with this report descriptor speaks HID++.
pub fn speaks(descriptor: &[u8]) -> bool {
    descriptor.windows(2).any(|w| w == LONG_REPORT)
}

/// Whether the device didn't answer, as it does when it sleeps or is switched off.
pub fn asleep(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotConnected
}

impl Hidpp {
    /// Opens the device and asks it for a sign of life. `mark` is from 1 to 15.
    pub fn open(node: &Path, index: u8, mark: u8) -> io::Result<Hidpp> {
        let mut device = Hidpp { hid: Hid::open_node(node)?, index, mark, events: Vec::new() };
        device.ping()?;
        Ok(device)
    }

    pub fn ping(&mut self) -> io::Result<()> {
        self.call(ROOT, 1, &[0, 0, 0x5a]).map(drop)
    }

    /// Fails if the device was unplugged, without sending it anything.
    pub fn check(&self) -> io::Result<()> {
        self.hid.check()
    }

    /// The number the device gives a feature, if it has it.
    pub fn feature(&mut self, id: u16) -> io::Result<Option<u8>> {
        let index = self.call(ROOT, 0, &id.to_be_bytes())?[0];
        Ok((index != 0).then_some(index))
    }

    /// Calls a feature's function and returns its answer.
    pub fn call(&mut self, feature: u8, function: u8, args: &[u8]) -> io::Result<Data> {
        let request = request(self.index, feature, function << 4 | self.mark, args);
        for wait in [30, 60, 90, 0] {
            self.hid.send_long(&request)?;
            match self.answer(feature, function << 4 | self.mark)? {
                Reply::Answer(data) => return Ok(data),
                Reply::Failed(BUSY) if wait > 0 => std::thread::sleep(Duration::from_millis(wait)),
                Reply::Failed(code) => return Err(io::Error::other(format!("the device refused a command (error {code})"))),
                _ => return Err(io::Error::new(io::ErrorKind::NotConnected, "the device doesn't answer")),
            }
        }
        unreachable!("the last try returns")
    }

    fn answer(&mut self, feature: u8, function: u8) -> io::Result<Reply> {
        let deadline = Instant::now() + TIMEOUT;
        while let Some(report) = self.hid.next(deadline)? {
            match read(&report, feature, function) {
                Reply::Event(event) => self.events.push(event),
                Reply::Other => {}
                reply => return Ok(reply),
            }
        }
        Ok(Reply::Unreachable)
    }

    /// What the device told since the last time.
    pub fn events(&mut self) -> io::Result<Vec<Event>> {
        while let Some(report) = self.hid.next(Instant::now())? {
            if let Reply::Event(event) = read(&report, ROOT, 0) {
                self.events.push(event);
            }
        }
        Ok(std::mem::take(&mut self.events))
    }
}

fn request(index: u8, feature: u8, function: u8, args: &[u8]) -> [u8; LEN] {
    let mut out = [0; LEN];
    out[..4].copy_from_slice(&[LONG, index, feature, function]);
    out[4..][..args.len()].copy_from_slice(args);
    out
}

/// Makes sense of a report while waiting for the answer from `function`, which includes our mark.
fn read(report: &[u8], feature: u8, function: u8) -> Reply {
    let &[kind, _, from, func, code, ..] = report else { return Reply::Other };
    // Short reports only bring the receiver's own news.
    match (kind, from) {
        (_, UNREACHABLE) if [func, code] == [feature, function] => Reply::Unreachable,
        (LONG, ERROR) if [func, code] == [feature, function] => Reply::Failed(report[5]),
        (LONG, f) if f != ERROR && f != UNREACHABLE => {
            let data = report[4..LEN].try_into().expect("16 bytes");
            if (f, func) == (feature, function) {
                Reply::Answer(data)
            } else if func & 0x0f == 0 {
                Reply::Event(Event { feature: f, kind: func >> 4, data })
            } else {
                Reply::Other
            }
        }
        _ => Reply::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_long_reports() {
        let r = request(1, 9, 5 << 4 | 0xb, &[1, 3, 5]);
        assert_eq!((r.len(), &r[..8]), (20, &[0x11, 1, 9, 0x5b, 1, 3, 5, 0][..]));
    }

    #[test]
    fn answers_errors_and_events_are_told_apart() {
        let report = |start: &[u8]| {
            let mut r = [0; 64];
            r[..start.len()].copy_from_slice(start);
            r
        };
        let read = |start: &[u8]| read(&report(start), 9, 0x5b);
        assert!(matches!(read(&[0x11, 1, 9, 0x5b, 7]), Reply::Answer(d) if d[0] == 7));
        assert!(matches!(read(&[0x11, 1, 0xff, 9, 0x5b, 8]), Reply::Failed(8)));
        assert!(matches!(read(&[0x10, 1, 0x8f, 9, 0x5b, 4]), Reply::Unreachable));
        assert!(matches!(read(&[0x11, 1, 9, 0x10, 0]), Reply::Event(Event { feature: 9, kind: 1, .. })));
        assert!(matches!(read(&[0x11, 1, 9, 0x5a, 7]), Reply::Other), "another program's answer");
        assert!(matches!(read(&[0x11, 1, 0xff, 9, 0x5a, 8]), Reply::Other), "another program's error");
        assert!(matches!(read(&[0x01, 1, 9, 0x5b, 7]), Reply::Other), "the mouse moved");
    }

    #[test]
    fn only_devices_with_long_reports_speak_it() {
        assert!(speaks(&[0x06, 0x00, 0xff, 0x85, 0x11, 0x95, 0x13]));
        assert!(!speaks(&[0x05, 0x01, 0x85, 0x01]));
    }
}
