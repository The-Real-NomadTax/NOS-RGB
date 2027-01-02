//! Minimal hidraw transport: 64-byte reports, request/response matched on a two-byte prefix.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const REPORT: usize = 64;
/// `HIDIOCSFEATURE` and `HIDIOCGFEATURE`, without the length.
const SET_FEATURE: libc::Ioctl = 0xc000_4806;
const GET_FEATURE: libc::Ioctl = 0xc000_4807;
const TIMEOUT: Duration = Duration::from_millis(1500);

pub struct Hid {
    file: File,
}

impl Hid {
    /// Opens the first hidraw node matching `vid`/`pid`, or `None` when it isn't plugged in.
    pub fn open(vid: u16, pid: u16) -> io::Result<Option<Hid>> {
        nodes(vid, pid)?.first().map(|node| Hid::open_node(node)).transpose()
    }

    pub fn open_node(node: &Path) -> io::Result<Hid> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(node)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", node.display())))?;
        Ok(Hid { file })
    }

    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        assert!(data.len() <= REPORT, "report too long");
        let mut report = [0u8; REPORT];
        report[..data.len()].copy_from_slice(data);
        self.file.write_all(&report)
    }

    /// Sends a report as it is, for commands longer than the usual 64 bytes.
    pub fn send_long(&mut self, report: &[u8]) -> io::Result<()> {
        self.file.write_all(report)
    }

    /// Fails if the device was unplugged, without sending it anything.
    pub fn check(&self) -> io::Result<()> {
        let mut fd = libc::pollfd { fd: self.file.as_raw_fd(), events: 0, revents: 0 };
        // SAFETY: `fd` is one valid pollfd for an open descriptor that outlives the call.
        let ready = unsafe { libc::poll(&mut fd, 1, 0) };
        if ready > 0 && fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            return Err(io::Error::from_raw_os_error(libc::ENODEV));
        }
        Ok(())
    }

    /// Sends `data` and waits for its reply. NZXT devices answer command `[a, b]` with a report
    /// starting `[a + 1, b]`. The kernel driver polls the same device, so unrelated reports are
    /// expected and skipped.
    pub fn request(&mut self, data: &[u8]) -> io::Result<[u8; REPORT]> {
        self.drain()?;
        self.send(data)?;
        self.wait_for([data[0] + 1, data[1]])
    }

    /// Sends `data` and returns whatever the device says within `wait`, if anything.
    pub fn send_and_listen(&mut self, data: &[u8], wait: Duration) -> io::Result<Option<[u8; REPORT]>> {
        self.drain()?;
        self.send(data)?;
        std::thread::sleep(wait);
        self.read_one()
    }

    /// Reads the feature report numbered `buf[0]`.
    pub fn get_feature(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.feature(GET_FEATURE, buf.as_mut_ptr(), buf.len())
    }

    /// Writes the feature report numbered `data[0]`.
    pub fn set_feature(&mut self, data: &[u8]) -> io::Result<()> {
        self.feature(SET_FEATURE, data.as_ptr().cast_mut(), data.len())
    }

    fn feature(&mut self, request: libc::Ioctl, data: *mut u8, len: usize) -> io::Result<()> {
        let request = request | (len as libc::Ioctl) << 16;
        // SAFETY: `data` is valid for `len` bytes, the size encoded in the request. The kernel
        // writes to it only for `GET_FEATURE`, where it comes from a mutable slice.
        match unsafe { libc::ioctl(self.file.as_raw_fd(), request, data) } {
            n if n < 0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    fn wait_for(&mut self, prefix: [u8; 2]) -> io::Result<[u8; REPORT]> {
        let deadline = Instant::now() + TIMEOUT;
        while let Some(report) = self.next(deadline)? {
            if report[..2] == prefix {
                return Ok(report);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("device did not answer {:02x} {:02x}", prefix[0] - 1, prefix[1]),
        ))
    }

    /// The next report, or `None` if none comes before the deadline. One that is already waiting
    /// counts even after it.
    pub fn next(&mut self, deadline: Instant) -> io::Result<Option<[u8; REPORT]>> {
        loop {
            if let Some(report) = self.read_one()? {
                return Ok(Some(report));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let mut fd = libc::pollfd { fd: self.file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: `fd` is one valid pollfd for an open descriptor that outlives the call.
            let ready = unsafe { libc::poll(&mut fd, 1, left.as_millis().max(1) as libc::c_int) };
            if ready < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }

    fn read_one(&mut self) -> io::Result<Option<[u8; REPORT]>> {
        let mut buf = [0u8; REPORT];
        match self.file.read(&mut buf) {
            Ok(_) => Ok(Some(buf)),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn drain(&mut self) -> io::Result<()> {
        // hidraw queues at most 64 reports per reader.
        for _ in 0..64 {
            if self.read_one()?.is_none() {
                break;
            }
        }
        Ok(())
    }
}

/// The hidraw nodes of every device matching `vid`/`pid`. A USB device can have several.
pub fn nodes(vid: u16, pid: u16) -> io::Result<Vec<PathBuf>> {
    let want = format!(":{vid:08X}:{pid:08X}");
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else { return Ok(Vec::new()) };
    let mut nodes = Vec::new();
    for entry in entries {
        let entry = entry?;
        let uevent = fs::read_to_string(entry.path().join("device/uevent")).unwrap_or_default();
        if uevent.lines().any(|l| l.starts_with("HID_ID=") && l.ends_with(&want)) {
            nodes.push(Path::new("/dev").join(entry.file_name()));
        }
    }
    Ok(nodes)
}

/// Every hidraw node there is, which changes when something is plugged in or out.
pub fn all_nodes() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else { return Vec::new() };
    let mut nodes: Vec<PathBuf> = entries.flatten().map(|e| Path::new("/dev").join(e.file_name())).collect();
    nodes.sort();
    nodes
}

/// The description a device gives of its reports.
pub fn descriptor(node: &Path) -> Vec<u8> {
    let name = node.file_name().unwrap_or_default();
    fs::read(Path::new("/sys/class/hidraw").join(name).join("device/report_descriptor")).unwrap_or_default()
}
