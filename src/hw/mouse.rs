//! Logitech's G502 mice: their lights, and what their buttons do.
//!
//! The mouse is asked what it can do, so one driver covers the series. Only the G502 X PLUS was
//! ever tried. It stays in its "onboard" mode throughout, as its buttons only follow the profile
//! stored on it there. Lights are taken over on top of that, and handed back when the app quits.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use super::hid::{descriptor, nodes};
use super::hidpp::{Event, Hidpp, asleep, speaks};
use super::lights::uniform;
use super::mystic::strip;
use crate::effects::{Place, Rgb};
use crate::stage::Driver;

const VID: u16 = 0x046d;
/// Product, name, and whether that is the mouse on its wireless receiver.
pub const MODELS: [(u16, &str, bool); 10] = [
    (0xc07d, "G502 Proteus Core", false),
    (0xc332, "G502 Proteus Spectrum", false),
    (0xc08b, "G502 HERO", false),
    (0xc08d, "G502 LIGHTSPEED", false),
    (0x407f, "G502 LIGHTSPEED", true),
    (0xc099, "G502 X", false),
    (0xc098, "G502 X LIGHTSPEED", false),
    (0x409f, "G502 X LIGHTSPEED", true),
    (0xc095, "G502 X PLUS", false),
    (0x4099, "G502 X PLUS", true),
];
/// The one that counts the profile it uses from zero, going by libratbag.
const FROM_ZERO: u16 = 0xc07d;
/// Marks for the two connections, so they don't take each other's answers.
const FOR_BUTTONS: u8 = 0x0b;
const FOR_LIGHTS: u8 = 0x0c;

const WIRELESS_STATUS: u16 = 0x1d4b;
const COLOR_LED_EFFECTS: u16 = 0x8070;
const RGB_EFFECTS: u16 = 0x8071;
const PER_LED: u16 = 0x8081;
const ONBOARD_PROFILES: u16 = 0x8100;

// What a button does.

/// A button's setting, as the mouse stores it in 4 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Off,
    Mouse(u16),
    /// A key with modifiers held. Without a key, just the modifiers.
    Key { modifiers: u8, key: u8 },
    Media(u16),
    /// Something the mouse does by itself, like changing its speed.
    Special(u8),
    /// A macro, or anything else this app can't make.
    Other([u8; 4]),
}

pub const LEFT_CLICK: Action = Action::Mouse(1);
/// Not set at all, which is how buttons start out in the second layer.
const UNSET: [u8; 4] = [0xff; 4];
pub const SHIFT: u8 = 0x0b;

pub const MOUSE: [(u16, &str); 5] = [(1, "Left click"), (2, "Right click"), (4, "Middle click"), (8, "Back"), (16, "Forward")];
pub const MEDIA: [(u16, &str); 11] = [
    (0xcd, "Play / pause"),
    (0xb5, "Next track"),
    (0xb6, "Previous track"),
    (0xb7, "Stop"),
    (0xe2, "Mute"),
    (0xe9, "Volume up"),
    (0xea, "Volume down"),
    (0x6f, "Screen brighter"),
    (0x70, "Screen darker"),
    (0x192, "Calculator"),
    (0x223, "Browser home"),
];
pub const SPECIAL: [(u8, &str); 13] = [
    (0x03, "DPI up"),
    (0x04, "DPI down"),
    (0x05, "Cycle DPI"),
    (0x06, "Default DPI"),
    (0x07, "DPI shift (hold)"),
    (0x01, "Scroll left"),
    (0x02, "Scroll right"),
    (0x11, "Scroll up"),
    (0x10, "Scroll down"),
    (0x08, "Next profile"),
    (0x09, "Previous profile"),
    (0x0a, "Cycle profiles"),
    (SHIFT, "G-Shift (hold)"),
];
/// Each has a bit for its left and its right key.
pub const MODIFIERS: [(u8, &str); 4] = [(0x11, "Ctrl"), (0x22, "Shift"), (0x44, "Alt"), (0x88, "Super")];
/// The bits for the left ones.
pub const LEFT_MODIFIERS: u8 = 0x0f;
/// Names of the keys from usage 0x04 on. The mouse sends key positions, named here as on a US keyboard.
const KEY_NAMES: &str = "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z 1 2 3 4 5 6 7 8 9 0 \
    Enter Escape Backspace Tab Space - = [ ] \\ # ; ' ` , . / CapsLock \
    F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 PrintScreen ScrollLock Pause \
    Insert Home PageUp Delete End PageDown Right Left Down Up NumLock \
    Num/ Num* Num- Num+ NumEnter Num1 Num2 Num3 Num4 Num5 Num6 Num7 Num8 Num9 Num0 Num.";
const FIRST_KEY: u8 = 0x04;
/// F13 to F24, which no keyboard has but every program can be told to use.
const F13: u8 = 0x68;

/// Every key that can be picked, with its name.
pub fn keys() -> Vec<(u8, String)> {
    let named = (FIRST_KEY..).zip(KEY_NAMES.split_ascii_whitespace().map(str::to_owned));
    // Usage 0x32 is a second "\" that US keyboards don't have.
    let extra = (0..12).map(|i| (F13 + i, format!("F{}", 13 + i)));
    named.filter(|(key, _)| *key != 0x32).chain(extra).collect()
}

fn named<T: PartialEq + Copy>(names: &[(T, &str)], value: T) -> Option<String> {
    names.iter().find(|(v, _)| *v == value).map(|(_, name)| (*name).to_owned())
}

impl Action {
    fn read(raw: [u8; 4]) -> Action {
        let wide = u16::from_be_bytes([raw[2], raw[3]]);
        match raw {
            UNSET | [0x90, 0, ..] | [0x80, 2, 0, 0] => Action::Off,
            [0x80, 1, ..] => Action::Mouse(wide),
            [0x80, 2, modifiers, key] => Action::Key { modifiers, key },
            [0x80, 3, ..] => Action::Media(wide),
            [0x90, special, 0, 0] => Action::Special(special),
            _ => Action::Other(raw),
        }
    }

    fn raw(self, shifted: bool) -> [u8; 4] {
        let wide = |kind, value: u16| {
            let [high, low] = value.to_be_bytes();
            [0x80, kind, high, low]
        };
        match self {
            Action::Off if shifted => UNSET,
            Action::Off => [0x90, 0, 0, 0],
            Action::Mouse(buttons) => wide(1, buttons),
            Action::Key { modifiers, key } => [0x80, 2, modifiers, key],
            Action::Media(usage) => wide(3, usage),
            Action::Special(special) => [0x90, special, 0, 0],
            Action::Other(raw) => raw,
        }
    }

    pub fn name(self) -> String {
        match self {
            Action::Off => "Off".into(),
            Action::Mouse(b) => named(&MOUSE, b).unwrap_or_else(|| format!("Mouse button {}", b.trailing_zeros() + 1)),
            Action::Key { modifiers, key } => {
                let held = MODIFIERS.iter().filter(|(bits, _)| modifiers & bits != 0).map(|(_, name)| (*name).to_owned());
                let key = (key != 0).then(|| {
                    keys().into_iter().find(|(k, _)| *k == key).map_or_else(|| format!("Key {key:#04x}"), |(_, name)| name)
                });
                held.chain(key).collect::<Vec<_>>().join(" + ")
            }
            Action::Media(usage) => named(&MEDIA, usage).unwrap_or_else(|| format!("Media {usage:#x}")),
            Action::Special(0x0c) => "Battery level".into(),
            Action::Special(special) => named(&SPECIAL, special).unwrap_or_else(|| format!("Mouse function {special:#x}")),
            Action::Other([0, ..]) => "Macro".into(),
            Action::Other(_) => "Something else".into(),
        }
    }
}

/// What a button is called, going by what it does when new.
fn button_name(i: usize, new: Action) -> String {
    let name = match new {
        Action::Mouse(1) => "Left button",
        Action::Mouse(2) => "Right button",
        Action::Mouse(4) => "Wheel press",
        Action::Mouse(8) => "Side back",
        Action::Mouse(16) => "Side forward",
        Action::Special(0x07) => "Thumb button",
        Action::Special(0x01) => "Wheel left",
        Action::Special(0x02) => "Wheel right",
        Action::Special(0x03) => "DPI up",
        Action::Special(0x04) => "DPI down",
        Action::Special(0x08..=0x0a) => "Behind the wheel",
        _ => return format!("Button {}", i + 1),
    };
    name.into()
}

// The profile stored on the mouse.

const BUTTONS_AT: usize = 32;
const SHIFTED_AT: usize = 96;
const SHIFTED_END: usize = 160;
const NAME_END: usize = 208;
const MAX_BUTTONS: usize = 16;
/// The smallest sector that holds all of that and its checksum.
const SMALLEST: usize = NAME_END + 2;
/// Where the list of profiles is, and the profile that came with the mouse, which never changes.
const DIRECTORY: u16 = 0x0000;
const BUILT_IN: u16 = 0x0100;
const ONBOARD: u8 = 1;
const CHUNK: usize = 16;

/// A piece of the mouse's memory. The last two bytes are a checksum over the rest.
#[derive(Clone, Debug, PartialEq)]
struct Sector(Vec<u8>);

impl Sector {
    fn checksum(&self) -> [u8; 2] {
        let sum = self.0[..self.0.len() - 2].iter().fold(0xffffu16, |crc, byte| {
            let mut t = (crc >> 8) as u8 ^ byte;
            t ^= t >> 4;
            let t = u16::from(t);
            crc << 8 ^ t << 12 ^ t << 5 ^ t
        });
        sum.to_be_bytes()
    }

    fn valid(&self) -> bool {
        self.0[self.0.len() - 2..] == self.checksum()
    }

    fn seal(&mut self) {
        let (sum, end) = (self.checksum(), self.0.len() - 2);
        self.0[end..].copy_from_slice(&sum);
    }

    fn at(shifted: bool, button: usize) -> usize {
        (if shifted { SHIFTED_AT } else { BUTTONS_AT }) + button * 4
    }

    fn action(&self, shifted: bool, button: usize) -> Action {
        let at = Sector::at(shifted, button);
        Action::read(self.0[at..at + 4].try_into().expect("4 bytes"))
    }

    fn set(&mut self, shifted: bool, button: usize, action: Action) {
        let at = Sector::at(shifted, button);
        self.0[at..at + 4].copy_from_slice(&action.raw(shifted));
    }

    fn buttons(&self) -> &[u8] {
        &self.0[BUTTONS_AT..SHIFTED_END]
    }

    /// Turns a profile on in the list of them, or starts a new list that has only that one on.
    fn enable(&mut self, profile: u16, count: u8) {
        let [high, low] = profile.to_be_bytes();
        let listed = self.valid().then(|| self.0.chunks(4).position(|e| e.len() == 4 && e[..2] == [high, low])).flatten();
        match listed {
            Some(i) => self.0[i * 4 + 2] = 1,
            None => {
                self.0.fill(0xff);
                for i in 0..usize::from(count) {
                    let [high, low] = (i as u16 + 1).to_be_bytes();
                    self.0[i * 4..][..3].copy_from_slice(&[high, low, u8::from([high, low] == profile.to_be_bytes())]);
                }
            }
        }
        self.seal();
    }
}

/// What the Mouse page shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Buttons {
    /// Each button's name and what it does, alone and with G-Shift held.
    pub buttons: Vec<(String, [Action; 2])>,
    pub has_shift: bool,
    /// Whether they differ from what they were before this app first changed them.
    pub restorable: bool,
}

/// A change to one button: whether it is for the second layer, which one, and what it does now.
pub type Change = (bool, usize, Action);

pub struct Mouse {
    pub model: &'static str,
    hidpp: Hidpp,
    node: PathBuf,
    index: u8,
    wireless: bool,
    memory: Option<Memory>,
    /// Held while writing to the mouse, so that its lights wait.
    writing: Arc<Mutex<()>>,
}

/// How the mouse's memory is laid out.
struct Memory {
    feature: u8,
    size: usize,
    profiles: u8,
    from_zero: bool,
    has_shift: bool,
    /// Button names, in order.
    names: Vec<String>,
    /// Where to keep the buttons as they were.
    backups: Option<PathBuf>,
    /// For the files there, as someone may have two mice.
    id: String,
}

impl Mouse {
    /// Opens the first G502 that answers. `backups` is a folder for what its buttons were.
    pub fn open(backups: Option<PathBuf>) -> io::Result<Option<Mouse>> {
        let mut problem = None;
        for (pid, model, wireless) in MODELS {
            for node in nodes(VID, pid)?.into_iter().filter(|node| speaks(&descriptor(node))) {
                let index = if wireless { 1 } else { 0xff };
                let found = Hidpp::open(&node, index, FOR_BUTTONS).and_then(|hidpp| {
                    let mut mouse = Mouse { model, hidpp, node, index, wireless, memory: None, writing: Arc::default() };
                    mouse.memory = mouse.memory(backups.clone(), pid)?;
                    Ok(mouse)
                });
                match found {
                    Ok(mouse) => return Ok(Some(mouse)),
                    // A sleeping mouse, or one that is on its cable right now.
                    Err(e) if asleep(&e) => {}
                    Err(e) => problem = Some(e),
                }
            }
        }
        problem.map_or(Ok(None), Err)
    }

    fn memory(&mut self, backups: Option<PathBuf>, pid: u16) -> io::Result<Option<Memory>> {
        let Some(feature) = self.hidpp.feature(ONBOARD_PROFILES)? else { return Ok(None) };
        let d = self.hidpp.call(feature, 0, &[])?;
        let [memory, profile, _, profiles, _, buttons, _, high, low, layout, ..] = d;
        let size = usize::from(u16::from_be_bytes([high, low]));
        // Anything else may be laid out differently, and is left alone.
        if memory != 1 || !(1..=5).contains(&profile) || size < SMALLEST || profiles == 0 {
            return Ok(None);
        }
        let uniq = fs::read_to_string(Path::new("/sys/class/hidraw").join(self.node.file_name().unwrap_or_default()).join("device/uevent"))
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("HID_UNIQ="))
            .unwrap_or_default()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "");
        let (from_zero, has_shift, id) = (pid == FROM_ZERO, layout & 3 == 2, format!("{pid:04x}-{uniq}"));
        let mut memory = Memory { feature, size, profiles, from_zero, has_shift, names: Vec::new(), backups, id };
        let new = match self.read(&memory, BUILT_IN | 1) {
            Err(e) if asleep(&e) => return Err(e),
            // Without it the buttons are just numbered.
            new => new.unwrap_or_else(|_| Sector(vec![0xff; size])),
        };
        memory.names = (0..usize::from(buttons).min(MAX_BUTTONS)).map(|i| button_name(i, new.action(false, i))).collect();
        Ok(Some(memory))
    }

    /// Whether this is the same mouse on the same connection.
    pub fn same(&self, other: &Mouse) -> bool {
        self.node == other.node
    }

    /// Fails if the mouse was unplugged.
    pub fn check(&self) -> io::Result<()> {
        self.hidpp.check()
    }

    /// The mouse's lights, on a connection of their own, if it has any.
    pub fn lights(&self) -> io::Result<Option<Lights>> {
        Lights::open(Hidpp::open(&self.node, self.index, FOR_LIGHTS)?, self.wireless, self.writing.clone())
    }

    fn read(&mut self, m: &Memory, sector: u16) -> io::Result<Sector> {
        let mut data = vec![0; m.size];
        for at in (0..m.size).step_by(CHUNK) {
            // It refuses to read past the end.
            let at = at.min(m.size - CHUNK);
            let [[s1, s0], [a1, a0]] = [sector, at as u16].map(u16::to_be_bytes);
            data[at..at + CHUNK].copy_from_slice(&self.hidpp.call(m.feature, 5, &[s1, s0, a1, a0])?);
        }
        Ok(Sector(data))
    }

    fn write(&mut self, m: &Memory, sector: u16, data: &Sector) -> io::Result<()> {
        assert!(data.valid() && sector < BUILT_IN, "only whole sectors of the mouse's own memory");
        let [[s1, s0], [n1, n0]] = [sector, m.size as u16].map(u16::to_be_bytes);
        self.hidpp.call(m.feature, 6, &[s1, s0, 0, 0, n1, n0])?;
        for chunk in data.0.chunks(CHUNK) {
            let mut padded = [0xff; CHUNK];
            padded[..chunk.len()].copy_from_slice(chunk);
            self.hidpp.call(m.feature, 7, &padded)?;
        }
        self.hidpp.call(m.feature, 8, &[])?;
        if self.read(m, sector)? != *data {
            return Err(io::Error::other("the mouse didn't store the change"));
        }
        Ok(())
    }

    /// The profile in use, and whether it is one that can be changed.
    fn current(&mut self, m: &Memory) -> io::Result<(u16, Sector, bool)> {
        let d = self.hidpp.call(m.feature, 4, &[])?;
        let sector = match u16::from_be_bytes([d[0], d[1]]) {
            n if m.from_zero => n.saturating_add(1),
            0 => 1, // None yet.
            n => n,
        };
        if sector <= u16::from(m.profiles) {
            let data = self.read(m, sector)?;
            if data.valid() {
                return Ok((sector, data, true));
            }
        }
        Ok((1, self.read(m, BUILT_IN | 1)?, false))
    }

    /// What the buttons do now, or `None` if the mouse can't store that.
    pub fn buttons(&mut self) -> io::Result<Option<Buttons>> {
        self.with_memory(|mouse, m| {
            let (sector, data, _) = mouse.current(m)?;
            Ok(m.show(sector, &data))
        })
    }

    /// Changes buttons, keeping a copy of what they were before the first time.
    pub fn assign(&mut self, changes: &[Change]) -> io::Result<Option<Buttons>> {
        self.with_memory(|mouse, m| {
            mouse.change(m, |m, data| {
                for (shifted, button, action) in changes {
                    if *button < m.names.len() {
                        data.set(*shifted, *button, *action);
                    }
                }
                Ok(())
            })
        })
    }

    /// Puts the buttons back to what they were before this app first changed them.
    pub fn restore(&mut self) -> io::Result<Option<Buttons>> {
        self.with_memory(|mouse, m| {
            let (sector, _, _) = mouse.current(m)?;
            let old = m.backup(sector).ok_or_else(|| io::Error::other("there is no copy of the old buttons"))?;
            mouse.change(m, |_, data| {
                data.0[BUTTONS_AT..SHIFTED_END].copy_from_slice(old.buttons());
                Ok(())
            })
        })
    }

    fn with_memory(&mut self, run: impl FnOnce(&mut Mouse, &Memory) -> io::Result<Buttons>) -> io::Result<Option<Buttons>> {
        let Some(memory) = self.memory.take() else { return Ok(None) };
        let result = run(self, &memory);
        self.memory = Some(memory);
        result.map(Some)
    }

    fn change(&mut self, m: &Memory, edit: impl FnOnce(&Memory, &mut Sector) -> io::Result<()>) -> io::Result<Buttons> {
        let (sector, old, stored) = self.current(m)?;
        let mut data = old.clone();
        edit(m, &mut data)?;
        if !(0..m.names.len()).any(|i| data.action(false, i) == LEFT_CLICK) {
            return Err(io::Error::other("one button has to stay on left click"));
        }
        if data == old {
            return Ok(m.show(sector, &old));
        }
        data.seal();
        m.back_up(sector, &old)?;
        if !stored {
            // The mouse is on the profile it came with. Its first own one is used from now on, so
            // keep what was in there.
            let unused = self.read(m, sector)?;
            if unused.valid() {
                m.keep(m.file(&format!("{sector}-unused")), &unused)?;
            }
        }
        let writing = self.writing.clone();
        let _writing = writing.lock().unwrap_or_else(PoisonError::into_inner);
        self.write(m, sector, &data)?;
        if !stored {
            let mut list = self.read(m, DIRECTORY)?;
            list.enable(sector, m.profiles);
            self.write(m, DIRECTORY, &list)?;
        }
        // Buttons only follow the profile in this mode, and picking the profile makes it look again.
        if self.hidpp.call(m.feature, 2, &[])?[0] != ONBOARD {
            self.hidpp.call(m.feature, 1, &[ONBOARD])?;
        }
        self.hidpp.call(m.feature, 3, &sector.to_be_bytes())?;
        Ok(m.show(sector, &data))
    }
}

impl Memory {
    fn show(&self, sector: u16, data: &Sector) -> Buttons {
        let buttons = self.names.iter().enumerate();
        Buttons {
            buttons: buttons.map(|(i, name)| (name.clone(), [data.action(false, i), data.action(true, i)])).collect(),
            has_shift: self.has_shift,
            restorable: self.backup(sector).is_some_and(|old| old.buttons() != data.buttons()),
        }
    }

    fn file(&self, name: &str) -> Option<PathBuf> {
        Some(self.backups.as_ref()?.join(format!("{}-{name}.bin", self.id)))
    }

    fn backup(&self, sector: u16) -> Option<Sector> {
        fs::read(self.file(&sector.to_string())?).ok().filter(|d| d.len() == self.size).map(Sector)
    }

    fn back_up(&self, sector: u16, data: &Sector) -> io::Result<()> {
        if self.backup(sector).is_some() { Ok(()) } else { self.keep(self.file(&sector.to_string()), data) }
    }

    fn keep(&self, file: Option<PathBuf>, data: &Sector) -> io::Result<()> {
        let failed = |e: io::Error| io::Error::other(format!("no copy of the old buttons could be made: {e}"));
        let Some(file) = file else { return Err(failed(io::Error::other("no home directory"))) };
        fs::create_dir_all(file.parent().expect("it is in a folder")).and_then(|()| fs::write(file, &data.0)).map_err(failed)
    }
}

// The lights.

/// Shortest time between colors. Faster works, but costs battery.
const FRAME: Duration = Duration::from_millis(50);
/// How often to look for a mouse that fell asleep.
const LOOK: Duration = Duration::from_secs(5);
/// Most LEDs in one report.
const LEDS_PER_REPORT: usize = 4;
/// The kind of effect that is one color.
const ONE_COLOR: u16 = 1;

/// How the mouse takes colors.
#[derive(Debug)]
enum Way {
    /// Each LED on its own: the feature for taking over, its number of effects, the feature for
    /// LEDs, and their ids.
    Each { rgb: u8, effects: u8, leds: u8, ids: Vec<u8> },
    /// One color for each part of the mouse: the feature, then each part and the number its
    /// one-color effect has there.
    Parts { feature: u8, parts: Vec<(u8, u8)> },
}

#[derive(Debug, PartialEq)]
enum Use {
    Active,
    /// Left alone since a moment.
    Idle(Instant),
    /// The lights are out until the mouse is used again.
    Dark,
}

pub struct Lights {
    hidpp: Hidpp,
    way: Way,
    /// Tells when a wireless mouse is back.
    status: Option<u8>,
    /// Held while the mouse's memory is being written.
    writing: Arc<Mutex<()>>,
    /// How long after going idle the lights go out, for mice on a battery.
    rest: Option<Duration>,
    in_use: Use,
    /// Whether the mouse follows us rather than its own lighting.
    claimed: bool,
    shown: Vec<Rgb>,
    /// When to try again after it stopped answering.
    retry_at: Option<Instant>,
}

impl Lights {
    fn open(mut hidpp: Hidpp, wireless: bool, writing: Arc<Mutex<()>>) -> io::Result<Option<Lights>> {
        let mut rest = None;
        let way = if let (Some(rgb), Some(leds)) = (hidpp.feature(RGB_EFFECTS)?, hidpp.feature(PER_LED)?) {
            let effects = hidpp.call(rgb, 0, &[0, 0xff])?[4];
            let ids = led_ids(&hidpp.call(leds, 0, &[])?[2..]);
            if wireless {
                let d = hidpp.call(rgb, 7, &[])?;
                let [idle, sleep] = [[d[3], d[4]], [d[5], d[6]]].map(u16::from_be_bytes);
                rest = (sleep > 0).then(|| Duration::from_secs(sleep.saturating_sub(idle).into()));
            }
            Way::Each { rgb, effects, leds, ids }
        } else if let Some(feature) = hidpp.feature(COLOR_LED_EFFECTS)? {
            let mut parts = Vec::new();
            for part in 0..hidpp.call(feature, 0, &[])?[0] {
                let effects = hidpp.call(feature, 1, &[part])?[3];
                for effect in 0..effects {
                    let d = hidpp.call(feature, 2, &[part, effect])?;
                    if u16::from_be_bytes([d[2], d[3]]) == ONE_COLOR {
                        parts.push((part, effect));
                        break;
                    }
                }
            }
            Way::Parts { feature, parts }
        } else {
            return Ok(None);
        };
        let status = if wireless { hidpp.feature(WIRELESS_STATUS)? } else { None };
        let lights = Lights { hidpp, way, status, writing, rest, in_use: Use::Active, claimed: false, shown: Vec::new(), retry_at: None };
        Ok((!lights.places().is_empty()).then_some(lights))
    }

    /// Where the LEDs are on the canvas: in a line, in the mouse's own order.
    pub fn places(&self) -> Vec<Place> {
        let count = match &self.way {
            Way::Each { ids, .. } => ids.len(),
            Way::Parts { parts, .. } => parts.len(),
        };
        if count == 0 { Vec::new() } else { strip(count.min(u8::MAX.into()) as u8) }
    }

    /// Takes the lights over from the mouse's own effects.
    fn claim(&mut self) -> io::Result<()> {
        match self.way {
            Way::Each { rgb, effects, .. } => {
                self.hidpp.call(rgb, 5, &[1, 3, 5])?;
                // The number after the last effect stands for none of them.
                let mut none = [0; 13];
                [none[0], none[1], none[12]] = [0xff, effects, 1];
                self.hidpp.call(rgb, 1, &none)?;
            }
            Way::Parts { feature, .. } => drop(self.hidpp.call(feature, 8, &[1])?),
        }
        self.claimed = true;
        self.shown.clear();
        Ok(())
    }

    fn paint(&mut self, colors: &[Rgb]) -> io::Result<()> {
        match &self.way {
            Way::Each { leds, ids, .. } => {
                for report in led_reports(ids, colors) {
                    self.hidpp.call(*leds, if report.len() == 5 { 5 } else { 1 }, &report)?;
                }
                self.hidpp.call(*leds, 7, &[0])?;
            }
            Way::Parts { feature, parts } => {
                for (i, ((part, effect), [r, g, b])) in parts.iter().zip(colors).enumerate() {
                    if self.shown.get(i) != Some(&[*r, *g, *b]) {
                        self.hidpp.call(*feature, 3, &[*part, *effect, *r, *g, *b])?;
                    }
                }
            }
        }
        self.shown = colors.to_vec();
        Ok(())
    }

    /// Notices when the mouse is put down, picked up, or comes back from sleep.
    fn listen(&mut self) -> io::Result<()> {
        let events = self.hidpp.events()?;
        if events.iter().any(|e| Some(e.feature) == self.status) {
            self.in_use = Use::Active;
            self.claimed = false;
        }
        let Way::Each { rgb, .. } = self.way else { return Ok(()) };
        for Event { feature, kind, data } in events {
            match (feature == rgb && kind == 1, data[0], &self.in_use) {
                (true, 0, Use::Active) => {
                    self.in_use = Use::Idle(Instant::now());
                    self.hidpp.call(rgb, 5, &[1, 3, 3])?; // Watch for it being used again.
                }
                (true, 1.., Use::Idle(_) | Use::Dark) => {
                    if self.in_use == Use::Dark {
                        self.hidpp.call(rgb, 8, &[1, 1])?;
                    }
                    self.in_use = Use::Active;
                    self.claimed = false;
                }
                _ => {}
            }
        }
        if let (Use::Idle(since), Some(rest)) = (&self.in_use, self.rest)
            && since.elapsed() >= rest
        {
            self.hidpp.call(rgb, 8, &[1, 3])?;
            self.in_use = Use::Dark;
        }
        Ok(())
    }

    fn update(&mut self, colors: &[Rgb]) -> io::Result<()> {
        let writing = self.writing.clone();
        let _turn = match writing.try_lock() {
            Err(TryLockError::WouldBlock) => return Ok(()),
            turn => turn,
        };
        if let Some(at) = self.retry_at {
            if Instant::now() < at && self.hidpp.events()?.is_empty() {
                return Ok(());
            }
            self.hidpp.ping()?;
            self.retry_at = None;
            self.in_use = Use::Active;
            self.claimed = false;
        }
        self.listen()?;
        if self.in_use == Use::Dark {
            return Ok(());
        }
        if !self.claimed {
            self.claim()?;
        }
        if self.shown != colors {
            self.paint(colors)?;
        }
        Ok(())
    }
}

impl Driver for Lights {
    fn set(&mut self, _: u8, colors: &[Rgb], _: bool) -> io::Result<()> {
        match self.update(colors) {
            Err(e) if asleep(&e) => {
                self.hidpp.check()?;
                self.retry_at = Some(Instant::now() + LOOK);
                Ok(())
            }
            result => result,
        }
    }

    fn pause(&self) -> Duration {
        FRAME
    }

    /// Colors do stay, but asking for them again is how going idle and waking up get noticed.
    fn keeps(&self, _: &[Rgb]) -> bool {
        false
    }

    /// Gives the lights back, as the mouse would never turn them off otherwise.
    fn release(&mut self) {
        if !self.claimed && self.shown.is_empty() {
            return;
        }
        let _ = match self.way {
            Way::Each { rgb, .. } => self.hidpp.call(rgb, 5, &[1, 0, 0]),
            Way::Parts { feature, .. } => self.hidpp.call(feature, 8, &[0]),
        };
    }
}

/// The LEDs marked in a list of bits.
fn led_ids(bits: &[u8]) -> Vec<u8> {
    (0..).zip(bits).flat_map(|(i, byte)| (0..8).filter(move |bit| byte >> bit & 1 == 1).map(move |bit| i * 8 + bit)).collect()
}

/// The reports that set every LED: one with a range if they are all the same, or a few with up to
/// four LEDs each.
fn led_reports(ids: &[u8], colors: &[Rgb]) -> Vec<Vec<u8>> {
    if let (Some([r, g, b]), [first, .., last]) = (uniform(colors), ids) {
        return vec![vec![*first, *last, r, g, b]];
    }
    let leds: Vec<[u8; 4]> = ids.iter().zip(colors).map(|(id, [r, g, b])| [*id, *r, *g, *b]).collect();
    let full = |some: &[[u8; 4]]| {
        // Leftover room would count as LED 0 in black, so the last one is repeated.
        let last = some[some.len() - 1];
        some.iter().copied().chain(std::iter::repeat(last)).take(LEDS_PER_REPORT).flatten().collect()
    };
    leds.chunks(LEDS_PER_REPORT).map(full).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile laid out as the G502 X PLUS has it.
    fn profile() -> Sector {
        let mut data = Sector(vec![0xff; 255]);
        let buttons = [LEFT_CLICK, Action::Mouse(2), Action::Key { modifiers: 0, key: 0x18 }, Action::Media(0xcd), Action::Off];
        buttons.into_iter().enumerate().for_each(|(i, a)| data.set(false, i, a));
        data.seal();
        data
    }

    #[test]
    fn actions_are_stored_as_the_mouse_does_it() {
        for (raw, action, name) in [
            ([0x80, 1, 0, 0x10], Action::Mouse(16), "Forward"),
            ([0x80, 2, 0, 0x18], Action::Key { modifiers: 0, key: 0x18 }, "U"),
            ([0x80, 2, 3, 0x06], Action::Key { modifiers: 3, key: 6 }, "Ctrl + Shift + C"),
            ([0x80, 2, 0x10, 0x04], Action::Key { modifiers: 0x10, key: 4 }, "Ctrl + A"),
            ([0x80, 2, 8, 0], Action::Key { modifiers: 8, key: 0 }, "Super"),
            ([0x80, 3, 0, 0xcd], Action::Media(0xcd), "Play / pause"),
            ([0x80, 3, 1, 0x92], Action::Media(0x192), "Calculator"),
            ([0x90, 5, 0, 0], Action::Special(5), "Cycle DPI"),
            ([0x90, 0, 0, 0], Action::Off, "Off"),
            ([0, 2, 0, 0], Action::Other([0, 2, 0, 0]), "Macro"),
        ] {
            assert_eq!((Action::read(raw), action.raw(false), action.name().as_str()), (action, raw, name));
        }
        assert_eq!((Action::read(UNSET), Action::Off.raw(true)), (Action::Off, UNSET));
    }

    #[test]
    fn keys_have_the_names_on_them() {
        let keys = keys();
        let name = |key| keys.iter().find(|(k, _)| *k == key).unwrap().1.as_str();
        assert_eq!([0x04, 0x1d, 0x1e, 0x27, 0x2c, 0x33, 0x3a, 0x45, 0x52, 0x63, 0x68, 0x73].map(name),
            ["A", "Z", "1", "0", "Space", ";", "F1", "F12", "Up", "Num.", "F13", "F24"]);
    }

    #[test]
    fn a_profile_keeps_its_checksum_and_the_rest_when_a_button_changes() {
        // The list of profiles read from a G502 X PLUS, with the checksum its own software made.
        let mut list = Sector(vec![0xff; 255]);
        list.0[..18].copy_from_slice(&[0, 1, 1, 255, 0, 2, 1, 255, 0, 3, 0, 255, 0, 4, 0, 255, 0, 5]);
        list.0[18] = 0;
        list.0[253..].copy_from_slice(&[0x82, 0x32]);
        assert!(list.valid());

        let old = profile();
        assert_eq!((old.action(false, 2).name().as_str(), old.action(true, 2)), ("U", Action::Off));
        let mut new = old.clone();
        new.set(false, 4, Action::Special(3));
        assert!(!new.valid());
        new.seal();
        assert!(new.valid());
        let changed: Vec<usize> = (0..253).filter(|i| old.0[*i] != new.0[*i]).collect();
        assert_eq!(changed, [BUTTONS_AT + 17]);
    }

    #[test]
    fn a_profile_is_turned_on_without_touching_others() {
        let mut list = Sector(vec![0xff; 255]);
        list.enable(1, 5);
        assert!(list.valid());
        assert_eq!(list.0[..22], [0, 1, 1, 255, 0, 2, 0, 255, 0, 3, 0, 255, 0, 4, 0, 255, 0, 5, 0, 255, 255, 255]);
        list.enable(3, 5);
        assert_eq!([list.0[2], list.0[6], list.0[10]], [1, 0, 1]);
        assert!(list.valid());
    }

    #[test]
    fn the_first_copy_of_the_old_buttons_is_kept() {
        let dir = std::env::temp_dir().join(format!("nos-control-mouse-{}", std::process::id()));
        let m = Memory { feature: 1, size: 255, profiles: 5, from_zero: false, has_shift: true, names: vec!["Left button".into()], backups: Some(dir.clone()), id: "x".into() };
        let old = profile();
        let mut new = old.clone();
        new.set(false, 4, Action::Mouse(8));
        m.back_up(1, &old).unwrap();
        m.back_up(1, &new).unwrap();
        let (kept, same, changed, other) = (m.backup(1), m.show(1, &old), m.show(1, &new), m.show(2, &new));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(kept, Some(old));
        assert_eq!([same, changed, other].map(|b| b.restorable), [false, true, false]);
    }

    #[test]
    fn leds_go_out_in_as_few_reports_as_possible() {
        let ids = led_ids(&[0xff, 0x01, 0, 0]);
        assert_eq!(ids, [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(led_reports(&ids, &[[1, 2, 3]; 9]), [[0, 8, 1, 2, 3]]);
        let colors: Vec<Rgb> = (0..9).map(|i| [i, 50, 60]).collect();
        let reports = led_reports(&ids, &colors);
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[0], [0, 0, 50, 60, 1, 1, 50, 60, 2, 2, 50, 60, 3, 3, 50, 60]);
        assert_eq!(reports[2], [8, 8, 50, 60].repeat(4), "never LED 0 by accident");
    }
}
