//! Fans plugged into the motherboard, through the `nct6687` kernel driver.
//!
//! The driver only runs a fan at one speed at a time, so this app has to keep following the
//! temperature. While it holds any fan it renews a lease (the driver's watchdog); if the app stops
//! for any reason, the lease runs out and the driver hands every fan back to the BIOS.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Seconds without a sign of life before the BIOS takes over again.
const LEASE: u32 = 30;
const HWMON: &str = "/sys/class/hwmon";

#[derive(Clone, Debug, PartialEq)]
pub struct Fan {
    /// The driver's channel number, from 1.
    pub id: u8,
    pub name: String,
    pub rpm: u16,
    pub duty: Option<u8>,
}

impl Fan {
    /// The lowest duty allowed. A pump on a pump header must keep moving.
    pub fn min(&self) -> u8 {
        if self.name.contains("Pump") { 40 } else { 0 }
    }
}

pub struct Board {
    dir: PathBuf,
    /// Fans that have turned since the app started; empty headers never do.
    seen: BTreeSet<u8>,
    /// Duty last given to each fan this app is driving.
    held: BTreeMap<u8, u8>,
}

impl Board {
    pub fn detect() -> Option<Board> {
        Self::find(Path::new(HWMON))
    }

    fn find(root: &Path) -> Option<Board> {
        let mut dirs = fs::read_dir(root).ok()?.flatten().map(|e| e.path());
        let dir = dirs.find(|dir| read(&dir.join("name")).is_some_and(|n| matches!(n.as_str(), "nct6683" | "nct6686" | "nct6687")))?;
        Some(Board { dir, seen: BTreeSet::new(), held: BTreeMap::new() })
    }

    pub fn present(&self) -> bool {
        self.dir.join("name").exists()
    }

    /// Whether speeds can be set. The kernel's own `nct6683` driver only reads them, and without
    /// the watchdog a crash would leave a fan stuck, so both must be there and writable.
    pub fn controllable(&self) -> bool {
        writable(&self.watchdog()) && (1..=8).any(|id| self.has_control(id))
    }

    fn has_control(&self, id: u8) -> bool {
        writable(&self.pwm(id)) && writable(&self.mode(id))
    }

    /// Connected fans, plus any in `keep` even if they are standing still.
    pub fn fans(&mut self, keep: impl Fn(u8) -> bool) -> Vec<Fan> {
        let mut fans = Vec::new();
        for id in 1..=9 {
            let Some(rpm) = number(&self.dir.join(format!("fan{id}_input"))) else { continue };
            if rpm > 0 {
                self.seen.insert(id);
            }
            if !self.seen.contains(&id) && !keep(id) {
                continue;
            }
            let name = read(&self.dir.join(format!("fan{id}_label"))).unwrap_or_else(|| format!("Fan {id}"));
            let duty = number(&self.pwm(id)).map(|raw| ((raw * 100 + 127) / 255).min(100) as u8);
            fans.push(Fan { id, name: name.replace('#', ""), rpm: rpm.min(u32::from(u16::MAX)) as u16, duty });
        }
        fans
    }

    /// Runs a fan at `duty` percent. Changes smaller than `step` are skipped, so a temperature
    /// that flickers doesn't make the fan hunt.
    pub fn hold(&mut self, id: u8, duty: u8, step: u8) -> io::Result<()> {
        // The BIOS can take a fan back, for example across suspend.
        let ours = read(&self.mode(id)).as_deref() == Some("1");
        if ours && self.held.get(&id).is_some_and(|last| last.abs_diff(duty) < step) {
            return Ok(());
        }
        // The lease comes first, so there is no moment when a crash could leave the fan stuck.
        self.renew()?;
        self.held.insert(id, duty);
        let raw = (u32::from(duty.min(100)) * 255 + 50) / 100;
        fs::write(self.pwm(id), raw.to_string()).inspect_err(|_| {
            // Forces another try next time.
            self.held.insert(id, u8::MAX);
        })
    }

    /// Gives a fan back to the BIOS.
    pub fn release(&mut self, id: u8) -> io::Result<()> {
        if !self.held.contains_key(&id) {
            return Ok(());
        }
        fs::write(self.mode(id), "2")?;
        self.held.remove(&id);
        if self.held.is_empty() { fs::write(self.watchdog(), "0") } else { Ok(()) }
    }

    pub fn release_all(&mut self) -> io::Result<()> {
        let held: Vec<u8> = self.held.keys().copied().collect();
        held.into_iter().try_for_each(|id| self.release(id))
    }

    /// Extends the lease while any fan is held. Call it at least every few seconds.
    pub fn keep_alive(&self) -> io::Result<()> {
        if self.held.is_empty() { Ok(()) } else { self.renew() }
    }

    fn renew(&self) -> io::Result<()> {
        fs::write(self.watchdog(), LEASE.to_string())
    }

    fn pwm(&self, id: u8) -> PathBuf {
        self.dir.join(format!("pwm{id}"))
    }

    fn mode(&self, id: u8) -> PathBuf {
        self.dir.join(format!("pwm{id}_enable"))
    }

    fn watchdog(&self) -> PathBuf {
        self.dir.join("fan_control_watchdog")
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        // If this fails, the lease runs out instead.
        let _ = self.release_all();
    }
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn number(path: &Path) -> Option<u32> {
    read(path)?.parse().ok()
}

fn writable(path: &Path) -> bool {
    // SAFETY: `path` is a valid C string for the whole call.
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A stand-in for the driver's directory. Plain files don't act on what is written to them, so
    /// tests play the driver's part where that matters.
    pub struct Fake(PathBuf);

    impl Fake {
        pub fn new(name: &str) -> Fake {
            let fake = Fake(std::env::temp_dir().join(format!("nos-control-board-{name}-{}", std::process::id())));
            let _ = fs::remove_dir_all(&fake.0);
            fs::create_dir_all(fake.0.join("hwmon0")).unwrap();
            fs::create_dir_all(fake.0.join("hwmon1")).unwrap();
            fs::write(fake.0.join("hwmon0/name"), "k10temp\n").unwrap();
            fake.set("name", "nct6687");
            fake.set("fan_control_watchdog", "0");
            for (id, label, rpm) in [(1, "CPU Fan", 0), (2, "Pump Fan", 0), (3, "System Fan #1", 900), (4, "System Fan #2", 0)] {
                fake.set(&format!("fan{id}_label"), label);
                fake.set(&format!("fan{id}_input"), &rpm.to_string());
                fake.set(&format!("pwm{id}"), "128");
                fake.set(&format!("pwm{id}_enable"), "2");
            }
            fake
        }

        pub fn board(&self) -> Board {
            Board::find(&self.0).unwrap()
        }

        pub fn set(&self, file: &str, value: &str) {
            fs::write(self.0.join("hwmon1").join(file), format!("{value}\n")).unwrap();
        }

        pub fn get(&self, file: &str) -> String {
            read(&self.0.join("hwmon1").join(file)).unwrap()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lists_only_fans_that_turn_or_are_configured() {
        let fake = Fake::new("list");
        let mut board = fake.board();
        assert!(board.controllable());
        let fan = Fan { id: 3, name: "System Fan 1".into(), rpm: 900, duty: Some(50) };
        assert_eq!(board.fans(|_| false), [fan]);
        fake.set("fan3_input", "0");
        assert_eq!(board.fans(|id| id == 2)[0].min(), 40, "a pump header keeps moving");
        let ids: Vec<u8> = board.fans(|id| id == 4).iter().map(|f| f.id).collect();
        assert_eq!(ids, [3, 4], "a fan that stopped stays listed");
    }

    #[test]
    fn holds_a_fan_under_a_lease_and_gives_it_back() {
        let fake = Fake::new("hold");
        let mut board = fake.board();
        board.keep_alive().unwrap();
        assert_eq!(fake.get("fan_control_watchdog"), "0", "no lease while nothing is held");

        board.hold(3, 40, 2).unwrap();
        assert_eq!((fake.get("pwm3"), fake.get("fan_control_watchdog")), ("102".into(), "30".into()));
        fake.set("pwm3_enable", "1"); // The driver does this on a write to pwm3.

        board.hold(3, 41, 2).unwrap();
        assert_eq!(fake.get("pwm3"), "102", "tiny changes are skipped");
        board.hold(3, 100, 2).unwrap();
        assert_eq!(fake.get("pwm3"), "255");

        fake.set("pwm3_enable", "2");
        fake.set("pwm3", "80");
        board.hold(3, 100, 2).unwrap();
        assert_eq!(fake.get("pwm3"), "255", "taken back from the BIOS");

        fake.set("pwm3_enable", "1");
        drop(board);
        assert_eq!((fake.get("pwm3_enable"), fake.get("fan_control_watchdog")), ("2".into(), "0".into()));
        assert_eq!(fake.get("pwm4_enable"), "2", "other fans were never touched");
    }

    #[test]
    fn refuses_to_control_without_the_watchdog() {
        let fake = Fake::new("watchdog");
        fs::remove_file(fake.0.join("hwmon1/fan_control_watchdog")).unwrap();
        assert!(!fake.board().controllable());
    }
}
