//! The keys and lights of a Keychron K2 Max (US layout, RGB) on its cable.
//!
//! It runs QMK, so it takes VIA's messages and some of Keychron's own, 32 bytes each way. Keychron
//! also updates the wireless chip (`0xaa`) and tests the factory's way (`0xab`) with them, so only
//! the ones named here are ever sent. What keys do is saved on the keyboard. Colors the app plays
//! only go to its memory, and its own lighting is put back when the app is done.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::hid::{self, Hid};
use super::mouse::{self, LEFT_MODIFIERS};
use crate::effects::{Place, Rgb};
use crate::stage::Driver;

const VID: u16 = 0x3434;
const PID: u16 = 0x0a20;
/// Its 2.4 GHz receiver, which doesn't pass these messages on.
const RECEIVER: u16 = 0xd030;
pub const MODEL: &str = "Keychron K2 Max";
/// How the description of the interface for messages starts.
const MESSAGES: [u8; 3] = [0x06, 0x60, 0xff];
const LEN: usize = 32;
const PATIENCE: Duration = Duration::from_millis(500);

// VIA's messages.
const GET_KEY: u8 = 0x04;
const SET_KEY: u8 = 0x05;
const SET: u8 = 0x07;
const GET: u8 = 0x08;
const SAVE: u8 = 0x09;
const GET_KEYS: u8 = 0x12;
/// What `SET`, `GET` and `SAVE` are about, and its settings.
const LIGHTS: u8 = 3;
const BRIGHTNESS: u8 = 1;
const EFFECT: u8 = 2;
const SPEED: u8 = 3;
const COLOR: u8 = 4;
// Keychron's.
const FIRMWARE: u8 = 0xa1;
const DEFAULT_LAYER: u8 = 0xa3;
/// Lights key by key, from firmware 1.1 on.
const RGB: u8 = 0xa8;
const LED_COUNT: u8 = 0x05;
const GET_KIND: u8 = 0x07;
const SET_KIND: u8 = 0x08;
const GET_COLORS: u8 = 0x09;
const SET_COLORS: u8 = 0x0a;
const GET_GROUPS: u8 = 0x0c;
const SET_GROUPS: u8 = 0x0d;
const GET_LIST: u8 = 0x0e;
const SET_LIST: u8 = 0x0f;

/// The most colors, groups and key codes in one message.
const COLORS: usize = 9;
const GROUPS: usize = 28;
const CODES: usize = 14;

const ROWS: usize = 6;
const COLS: usize = 16;
pub const LAYERS: usize = 4;
/// The layers for the switch on Mac, and for it on Windows. Each has one for while Fn is held next.
const MAC: usize = 0;
const WINDOWS: usize = 2;

/// A key and where it is, in key widths.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub name: &'static str,
    at: usize,
    pub row: usize,
    pub x: f32,
    pub width: f32,
}

const KEY_COUNT: usize = 84;
/// Each row's keys: what is printed on them, their column, and their width.
const LAYOUT: [&[(&str, u8, f32)]; ROWS] = [
    &[
        ("Esc", 0, 1.0), ("F1", 1, 1.0), ("F2", 2, 1.0), ("F3", 3, 1.0), ("F4", 4, 1.0), ("F5", 5, 1.0), ("F6", 6, 1.0), ("F7", 7, 1.0),
        ("F8", 8, 1.0), ("F9", 9, 1.0), ("F10", 10, 1.0), ("F11", 11, 1.0), ("F12", 12, 1.0), ("Screenshot", 13, 1.0), ("Delete", 14, 1.0),
        ("Light", 15, 1.0),
    ],
    &[
        ("`", 0, 1.0), ("1", 1, 1.0), ("2", 2, 1.0), ("3", 3, 1.0), ("4", 4, 1.0), ("5", 5, 1.0), ("6", 6, 1.0), ("7", 7, 1.0), ("8", 8, 1.0),
        ("9", 9, 1.0), ("0", 10, 1.0), ("-", 11, 1.0), ("=", 12, 1.0), ("Backspace", 13, 2.0), ("Page Up", 15, 1.0),
    ],
    &[
        ("Tab", 0, 1.5), ("Q", 1, 1.0), ("W", 2, 1.0), ("E", 3, 1.0), ("R", 4, 1.0), ("T", 5, 1.0), ("Y", 6, 1.0), ("U", 7, 1.0), ("I", 8, 1.0),
        ("O", 9, 1.0), ("P", 10, 1.0), ("[", 11, 1.0), ("]", 12, 1.0), ("\\", 13, 1.5), ("Page Down", 15, 1.0),
    ],
    &[
        ("Caps Lock", 0, 1.75), ("A", 1, 1.0), ("S", 2, 1.0), ("D", 3, 1.0), ("F", 4, 1.0), ("G", 5, 1.0), ("H", 6, 1.0), ("J", 7, 1.0),
        ("K", 8, 1.0), ("L", 9, 1.0), (";", 10, 1.0), ("'", 11, 1.0), ("Enter", 13, 2.25), ("Home", 15, 1.0),
    ],
    &[
        ("Left Shift", 0, 2.25), ("Z", 2, 1.0), ("X", 3, 1.0), ("C", 4, 1.0), ("V", 5, 1.0), ("B", 6, 1.0), ("N", 7, 1.0), ("M", 8, 1.0),
        (",", 9, 1.0), (".", 10, 1.0), ("/", 11, 1.0), ("Right Shift", 12, 1.75), ("Up", 13, 1.0), ("End", 15, 1.0),
    ],
    &[
        ("Left Ctrl", 0, 1.25), ("Left Win / Option", 1, 1.25), ("Left Alt / Command", 2, 1.25), ("Space", 6, 6.25),
        ("Right Alt / Command", 9, 1.0), ("Fn", 10, 1.0), ("Right Ctrl", 11, 1.0), ("Left", 12, 1.0), ("Down", 13, 1.0), ("Right", 15, 1.0),
    ],
];

/// Every key, in the order of their lights.
pub fn keys() -> Vec<Key> {
    let mut keys = Vec::with_capacity(KEY_COUNT);
    for (row, some) in LAYOUT.iter().enumerate() {
        let mut x = 0.0;
        for (name, col, width) in *some {
            keys.push(Key { name, at: row * COLS + usize::from(*col), row, x, width: *width });
            x += width;
        }
    }
    keys
}

pub fn places() -> Vec<Place> {
    keys().iter().map(|k| [f64::from((k.x + k.width / 2.0) / COLS as f32), (k.row as f64 + 0.5) / ROWS as f64]).collect()
}

/// What a key does, as QMK numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Code(pub u16);

pub const OFF: Code = Code(0);
/// With Fn held, the same as without.
pub const SAME: Code = Code(1);
const FIRST_KEY: u16 = 0x04;
const LAST_KEY: u16 = 0xa4;
const LEFT_CTRL: u16 = 0xe0;
const RIGHT_CTRL: u16 = 0xe4;
const LAST_MODIFIER: u16 = 0xe7;
/// Holds the layer whose number is added.
const HOLD_LAYER: u16 = 0x5220;

const MORE_KEYS: [(Code, &str); 5] = [
    (Code(0xe4), "Right Ctrl"), (Code(0xe5), "Right Shift"), (Code(0xe6), "Right Alt"), (Code(0xe7), "Right Super"), (Code(0x65), "Menu"),
];
pub const MEDIA: [(Code, &str); 20] = [
    (Code(0xae), "Play / pause"), (Code(0xab), "Next track"), (Code(0xac), "Previous track"), (Code(0xad), "Stop"),
    (Code(0xa9), "Volume up"), (Code(0xaa), "Volume down"), (Code(0xa8), "Mute"),
    (Code(0xbd), "Brightness up"), (Code(0xbe), "Brightness down"),
    (Code(0xb2), "Calculator"), (Code(0xb3), "My computer"), (Code(0xb1), "Mail"),
    (Code(0xb5), "Browser home"), (Code(0xb4), "Browser search"), (Code(0xb6), "Browser back"), (Code(0xb7), "Browser forward"),
    (Code(0xb9), "Browser refresh"), (Code(0xba), "Bookmarks"), (Code(0xa6), "Sleep"), (Code(0xa5), "Power"),
];
pub const MOUSE: [(Code, &str); 9] = [
    (Code(0xd1), "Left click"), (Code(0xd2), "Right click"), (Code(0xd3), "Middle click"), (Code(0xd4), "Back"), (Code(0xd5), "Forward"),
    (Code(0xd9), "Scroll up"), (Code(0xda), "Scroll down"), (Code(0xdb), "Scroll left"), (Code(0xdc), "Scroll right"),
];
/// What the keyboard does by itself, besides Fn.
const SPECIAL: [(Code, &str); 24] = [
    (Code(0x7820), "Light on / off"), (Code(0x7821), "Next light effect"), (Code(0x7822), "Previous light effect"),
    (Code(0x7827), "Light up"), (Code(0x7828), "Light down"), (Code(0x7823), "Light hue up"), (Code(0x7824), "Light hue down"),
    (Code(0x7825), "Light color up"), (Code(0x7826), "Light color down"), (Code(0x7829), "Light faster"), (Code(0x782a), "Light slower"),
    (Code(0x7e0b), "Bluetooth 1"), (Code(0x7e0c), "Bluetooth 2"), (Code(0x7e0d), "Bluetooth 3"), (Code(0x7e0e), "2.4 GHz"),
    (Code(0x7e0f), "Battery level"), (Code(0x7013), "N-key rollover"),
    (Code(0x7e06), "Task view"), (Code(0x7e07), "File explorer"), (Code(0x7e09), "Cortana"),
    (Code(0x7e04), "Mission Control"), (Code(0x7e05), "Launchpad"), (Code(0x7e08), "Mac screenshot"), (Code(0x7e0a), "Siri"),
];
/// The keys a Mac's keyboard has there, which the keyboard sends as modifiers.
const MAC_KEYS: [(Code, &str); 4] =
    [(Code(0x7e00), "Left Option"), (Code(0x7e01), "Right Option"), (Code(0x7e02), "Left Command"), (Code(0x7e03), "Right Command")];
/// Names too long for a key's picture, and what to put there.
const SHORT: [(&str, &str); 48] = [
    ("Escape", "Esc"), ("Backspace", "Bksp"), ("CapsLock", "Caps"), ("PrintScreen", "PrtSc"), ("ScrollLock", "ScrLk"), ("PageUp", "PgUp"),
    ("PageDown", "PgDn"), ("Insert", "Ins"), ("Delete", "Del"), ("NumLock", "NumLk"), ("NumEnter", "NumEnt"),
    ("Right Ctrl", "Ctrl"), ("Right Shift", "Shift"), ("Right Alt", "Alt"), ("Right Super", "Super"),
    ("Left Option", "Option"), ("Right Option", "Option"), ("Left Command", "Cmd"), ("Right Command", "Cmd"),
    ("Play / pause", "Play"), ("Next track", "Next"), ("Previous track", "Prev"), ("Volume up", "Vol +"), ("Volume down", "Vol −"),
    ("Brightness up", "Scr +"), ("Brightness down", "Scr −"), ("Calculator", "Calc"),
    ("Light on / off", "Light"), ("Next light effect", "Fx +"), ("Previous light effect", "Fx −"), ("Light up", "Light +"),
    ("Light down", "Light −"), ("Light hue up", "Hue +"), ("Light hue down", "Hue −"), ("Light color up", "Color +"),
    ("Light color down", "Color −"), ("Light faster", "Speed +"), ("Light slower", "Speed −"),
    ("Bluetooth 1", "BT 1"), ("Bluetooth 2", "BT 2"), ("Bluetooth 3", "BT 3"), ("Battery level", "Battery"), ("N-key rollover", "N-key"),
    ("Mac screenshot", "Shot"), ("Mission Control", "Mission"), ("Task view", "Tasks"), ("File explorer", "Files"), ("Fn (hold)", "Fn"),
];

impl Code {
    /// A key with others held, as the mouse module numbers those. Either may be 0.
    pub fn of(modifiers: u8, key: u16) -> Code {
        match (modifiers & LEFT_MODIFIERS, key) {
            (0, key) => Code(key),
            (one, 0) if one.is_power_of_two() => Code(LEFT_CTRL + one.trailing_zeros() as u16),
            (several, key) => Code(u16::from(several) << 8 | key),
        }
    }

    /// The modifiers held with it and its key, if it is about keys.
    pub fn parts(self) -> Option<(u8, u16)> {
        let (high, key) = (self.0 >> 8, self.0 & 0xff);
        match self.0 {
            LEFT_CTRL..RIGHT_CTRL => Some((1 << (self.0 - LEFT_CTRL), 0)),
            FIRST_KEY..=LAST_KEY | RIGHT_CTRL..=LAST_MODIFIER => Some((0, self.0)),
            // The left keys; the fifth bit would make them the right ones.
            0x0100..0x1000 if matches!(key, 0 | FIRST_KEY..=LAST_KEY | RIGHT_CTRL..=LAST_MODIFIER) => Some((high as u8, key)),
            _ => None,
        }
    }

    pub fn name(self) -> String {
        if let Some(name) = [&MORE_KEYS[..], &MEDIA, &MOUSE, &SPECIAL, &MAC_KEYS].into_iter().flatten().find(|(c, _)| *c == self) {
            return name.1.to_owned();
        }
        if let Some((modifiers, key)) = self.parts() {
            let held = mouse::Action::Key { modifiers, key: 0 }.name();
            let key = match key {
                0 => return held,
                RIGHT_CTRL..=LAST_MODIFIER => Code(key).name(),
                _ => mouse::Action::Key { modifiers: 0, key: key as u8 }.name(),
            };
            return if modifiers == 0 { key } else { format!("{held} + {key}") };
        }
        match self.0 {
            0 => "Off".into(),
            1 => "Same as without Fn".into(),
            0x5221 | 0x5223 => "Fn (hold)".into(),
            0x5220..=0x523f => format!("Layer {} (hold)", self.0 - HOLD_LAYER),
            0x7700..=0x777f => format!("Macro {}", self.0 - 0x7700 + 1),
            _ => format!("Function {:#06x}", self.0),
        }
    }

    /// Its name for the picture of a key.
    pub fn short(self) -> String {
        let name = self.name();
        SHORT.iter().find(|(long, _)| *long == name).map_or(name, |(_, short)| (*short).to_owned())
    }
}

/// Every key that can be picked.
pub fn key_choices() -> Vec<(u16, String)> {
    let keys = mouse::keys().into_iter().map(|(key, name)| (u16::from(key), name));
    keys.chain(MORE_KEYS.iter().map(|(code, name)| (code.0, (*name).to_owned()))).collect()
}

/// What can be picked that the keyboard does by itself, for a key on `layer`.
pub fn special(layer: usize) -> Vec<(Code, String)> {
    let fn_key = Code(HOLD_LAYER + (layer | 1) as u16);
    let all = std::iter::once((fn_key, "Fn (hold)")).chain(SPECIAL);
    all.chain(MAC_KEYS).map(|(code, name)| (code, name.to_owned())).collect()
}

/// The layer for the switch on that side, with or without Fn.
pub fn layer(windows: bool, with_fn: bool) -> usize {
    (if windows { WINDOWS } else { MAC }) + usize::from(with_fn)
}

/// The effects the keyboard plays by itself, and whether they have a speed and a color.
pub const GLOWS: [(&str, bool, bool); 23] = [
    ("Off", false, false), ("One color", false, true), ("Breathing", true, true), ("Spiral band", true, true), ("Color cycle", true, false),
    ("Rainbow sideways", true, false), ("Rainbow up and down", true, false), ("Rainbow arrow", true, false), ("Rainbow rings", true, false),
    ("Two rainbow rings", true, false), ("Rainbow pinwheel", true, false), ("Rainbow spiral", true, false), ("Two beacons", true, false),
    ("Rainbow beacon", true, false), ("Raindrops", true, false), ("Pixel rain", true, false), ("Typing heat", true, false),
    ("Digital rain", true, false), ("Pressed keys", true, true), ("Around pressed keys", true, true), ("Lines from pressed keys", true, true),
    ("Rainbow ripples", true, false), ("Ripples", true, true),
];
const BREATHING: u8 = 2;
/// Colors key by key, which can only be picked inside `GROUPED`.
const EACH_KEY: u8 = 23;
/// Two groups of keys with an effect each.
const GROUPED: u8 = 24;

/// The lighting the keyboard plays by itself.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Glow {
    /// A place in `GLOWS`, or one of the two that other programs set up.
    pub effect: u8,
    pub brightness: u8,
    pub speed: u8,
    /// Hue and saturation.
    pub color: [u8; 2],
}

impl Default for Glow {
    /// What it comes with.
    fn default() -> Self {
        Glow { effect: 5, brightness: 255, speed: 127, color: [0, 255] }
    }
}

impl Glow {
    pub fn rgb(&self) -> Rgb {
        rgb([self.color[0], self.color[1], 255])
    }

    pub fn set_rgb(&mut self, color: Rgb) {
        let [h, s, _] = hsv(color);
        self.color = [h, s];
    }
}

/// Everything about its own lighting that the app's colors take the place of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Own {
    glow: Glow,
    kind: u8,
    colors: Vec<[u8; 3]>,
    groups: Vec<u8>,
    lists: [[Entry; LIST]; 2],
}

/// The most effects a group goes through.
const LIST: usize = 5;
/// An effect, its hue, saturation and speed, and how many milliseconds it plays.
type Entry = [u8; 8];

/// Group 0 shows each key's color. Group 1 breathes at no speed at all, which is always dark.
const LISTS: [[Entry; LIST]; 2] = {
    let mut lists = [[[0; 8]; LIST]; 2];
    lists[0][0] = [EACH_KEY, 0, 0, 0, 0x88, 0x13, 0, 0];
    lists[1][0] = [BREATHING, 0, 0, 0, 0x88, 0x13, 0, 0];
    lists
};

/// The one connection that keys and lights share, so that each gets its own answers.
struct Link {
    hid: Hid,
    /// Where the keyboard's own lighting is kept while the app plays on it, in case the app crashes.
    file: Option<PathBuf>,
    /// The keyboard's own lighting, while the app plays on it.
    own: Option<Own>,
    /// The brightness the app last gave it.
    value: u8,
}

fn refused() -> io::Error {
    io::Error::other("the keyboard refused a setting")
}

impl Link {
    /// Sends a message and waits for the answer, which starts with the message's first `echo` bytes.
    /// `None` means the keyboard doesn't know it.
    fn try_ask(&mut self, message: &[u8], echo: usize) -> io::Result<Option<[u8; LEN]>> {
        while self.hid.next(Instant::now())?.is_some() {} // Late answers, and what other programs asked.
        let mut report = [0; LEN + 1]; // Starts with the report's number, 0.
        report[1..=message.len()].copy_from_slice(message);
        self.hid.send_long(&report)?;
        let deadline = Instant::now() + PATIENCE;
        while let Some(reply) = self.hid.next(deadline)? {
            if reply[..echo] == message[..echo] {
                return Ok(reply[..LEN].try_into().ok());
            }
            // It answers what it doesn't know by changing the first byte.
            if reply[0] == 0xff && reply[1..echo.max(2)] == report[2..=echo.max(2)] {
                return Ok(None);
            }
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, format!("the keyboard did not answer {:02x}", message[0])))
    }

    fn ask(&mut self, message: &[u8], echo: usize) -> io::Result<[u8; LEN]> {
        self.try_ask(message, echo)?.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, format!("the keyboard doesn't know {:02x}", message[0])))
    }

    /// One of Keychron's messages about lights. The answer starts with whether it worked.
    fn rgb(&mut self, command: u8, data: &[u8]) -> io::Result<Vec<u8>> {
        let reply = self.ask(&[&[RGB, command], data].concat(), 2)?;
        if reply[2] == 0 { Ok(reply[3..].to_vec()) } else { Err(refused()) }
    }

    fn setting(&mut self, id: u8) -> io::Result<[u8; 2]> {
        let reply = self.ask(&[GET, LIGHTS, id], 3)?;
        Ok([reply[3], reply[4]])
    }

    fn set(&mut self, id: u8, value: &[u8]) -> io::Result<()> {
        self.ask(&[&[SET, LIGHTS, id], value].concat(), 3).map(drop)
    }

    /// The keyboard rounds the brightness it is given down by one.
    fn set_brightness(&mut self, value: u8) -> io::Result<()> {
        self.set(BRIGHTNESS, &[value.saturating_add(u8::from(value > 0))])
    }

    fn read_glow(&mut self) -> io::Result<Glow> {
        Ok(Glow {
            effect: self.setting(EFFECT)?[0],
            brightness: self.setting(BRIGHTNESS)?[0],
            speed: self.setting(SPEED)?[0],
            color: self.setting(COLOR)?,
        })
    }

    fn write_glow(&mut self, glow: &Glow, save: bool) -> io::Result<()> {
        // A new effect starts from the saved settings a moment later, so it goes first.
        self.set(EFFECT, &[glow.effect])?;
        std::thread::sleep(SWITCH);
        self.set_brightness(glow.brightness)?;
        self.set(SPEED, &[glow.speed])?;
        self.set(COLOR, &glow.color)?;
        if save {
            self.ask(&[SAVE, LIGHTS], 2)?;
        }
        Ok(())
    }

    fn lists(&mut self) -> io::Result<[[Entry; LIST]; 2]> {
        let mut lists = [[[0; 8]; LIST]; 2];
        for (group, list) in lists.iter_mut().enumerate() {
            for (i, entry) in list.iter_mut().enumerate() {
                entry.copy_from_slice(&self.rgb(GET_LIST, &[group as u8, i as u8, 1])?[..8]);
            }
        }
        Ok(lists)
    }

    fn set_lists(&mut self, lists: &[[Entry; LIST]; 2]) -> io::Result<()> {
        for (group, list) in lists.iter().enumerate() {
            for (i, entry) in list.iter().enumerate() {
                self.rgb(SET_LIST, &[&[group as u8, i as u8, 1], &entry[..]].concat())?;
            }
        }
        Ok(())
    }

    fn set_groups(&mut self, groups: &[u8]) -> io::Result<()> {
        for (i, some) in groups.chunks(GROUPS).enumerate() {
            self.rgb(SET_GROUPS, &[&[(i * GROUPS) as u8, some.len() as u8], some].concat())?;
        }
        Ok(())
    }

    fn set_colors(&mut self, first: usize, colors: &[[u8; 3]]) -> io::Result<()> {
        self.rgb(SET_COLORS, &[&[first as u8, colors.len() as u8], colors.as_flattened()].concat()).map(drop)
    }

    fn read_own(&mut self) -> io::Result<Own> {
        let (mut colors, mut groups) = (Vec::new(), Vec::new());
        for first in (0..KEY_COUNT).step_by(COLORS) {
            let count = COLORS.min(KEY_COUNT - first);
            let reply = self.rgb(GET_COLORS, &[first as u8, count as u8])?;
            colors.extend_from_slice(&reply.as_chunks().0[..count]);
        }
        for first in (0..KEY_COUNT).step_by(GROUPS) {
            let count = GROUPS.min(KEY_COUNT - first);
            groups.extend_from_slice(&self.rgb(GET_GROUPS, &[first as u8, count as u8])?[..count]);
        }
        Ok(Own { glow: self.read_glow()?, kind: self.rgb(GET_KIND, &[])?[0], colors, groups, lists: self.lists()? })
    }

    /// Takes the lights over from the keyboard's own lighting, which is kept for later.
    fn take_over(&mut self) -> io::Result<()> {
        if self.own.is_none() {
            let now = self.read_own()?;
            let kept = || serde_json::from_slice::<Own>(&fs::read(self.file.as_ref()?).ok()?).ok();
            let own = if (now.glow.effect, now.lists) == (GROUPED, LISTS) {
                // The app was stopped while it played.
                kept().filter(|own| own.fits()).unwrap_or(Own { glow: Glow::default(), groups: vec![0; KEY_COUNT], ..now })
            } else {
                if let Some(file) = &self.file
                    && kept().as_ref() != Some(&now)
                {
                    let made = file.parent().map_or(Ok(()), fs::create_dir_all);
                    made.and_then(|()| fs::write(file, serde_json::to_vec(&now)?))?;
                }
                now
            };
            self.own = Some(own);
        }
        self.rgb(SET_KIND, &[0])?;
        self.set_lists(&LISTS)
    }

    /// Shows the app's colors, which are there already.
    fn enter(&mut self) -> io::Result<()> {
        self.set(EFFECT, &[GROUPED])?;
        std::thread::sleep(SWITCH);
        self.set_brightness(self.value)
    }

    fn give_back(&mut self) -> io::Result<()> {
        let Some(own) = self.own.take() else { return Ok(()) };
        self.write_glow(&own.glow, true)?;
        self.rgb(SET_KIND, &[own.kind])?;
        for (i, some) in own.colors.chunks(COLORS).enumerate() {
            self.set_colors(i * COLORS, some)?;
        }
        self.set_groups(&own.groups)?;
        self.set_lists(&own.lists)
    }
}

impl Own {
    fn fits(&self) -> bool {
        self.colors.len() == KEY_COUNT && self.groups.len() == KEY_COUNT
    }
}

/// How long the keyboard takes to start another effect.
const SWITCH: Duration = Duration::from_millis(30);

/// What the app shows of the keyboard.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub firmware: String,
    /// What each key does, by layer, in the order of `keys`.
    pub codes: Vec<Vec<Code>>,
    /// Whether its switch is on Windows.
    pub windows: bool,
    /// Whether keys were changed here, so that there is something to go back to.
    pub restorable: bool,
    pub glow: Glow,
    /// Whether the app is playing on it instead.
    pub playing: bool,
    /// Whether its firmware can show colors key by key.
    pub each_key: bool,
}

/// A layer, a key's place in `keys`, and what it should do.
pub type Change = (usize, usize, Code);

pub struct Keyboard {
    link: Arc<Mutex<Link>>,
    firmware: String,
    each_key: bool,
    /// Where its files go.
    dir: Option<PathBuf>,
}

fn lock(link: &Mutex<Link>) -> MutexGuard<'_, Link> {
    link.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Keyboard {
    /// Opens the keyboard if it is on its cable. `dir` is for copies of its keys and lighting.
    pub fn open(dir: Option<PathBuf>) -> io::Result<Option<Keyboard>> {
        let Some(node) = hid::nodes(VID, PID)?.into_iter().find(|n| hid::descriptor(n).starts_with(&MESSAGES)) else { return Ok(None) };
        let file = dir.as_ref().map(|d| d.join("k2-max-lighting.json"));
        let mut link = Link { hid: Hid::open_node(&node)?, file, own: None, value: 0 };
        let text = link.ask(&[FIRMWARE], 1)?;
        let firmware = String::from_utf8_lossy(&text[1..]).split([' ', '\0']).next().unwrap_or_default().trim_start_matches('v').to_owned();
        let each_key = link.try_ask(&[RGB, LED_COUNT], 2)?.is_some_and(|r| usize::from(r[3]) == KEY_COUNT);
        Ok(Some(Keyboard { link: Arc::new(Mutex::new(link)), firmware, each_key, dir }))
    }

    /// Whether the keyboard's receiver is plugged in.
    pub fn has_receiver() -> bool {
        hid::nodes(VID, RECEIVER).is_ok_and(|nodes| !nodes.is_empty())
    }

    /// Fails if it was unplugged.
    pub fn check(&self) -> io::Result<()> {
        lock(&self.link).hid.check()
    }

    /// Its lights, if they can be set key by key.
    pub fn lights(&self) -> Option<Lights> {
        self.each_key.then(|| Lights { link: self.link.clone(), shown: Vec::new(), groups: Vec::new(), looked: Instant::now() })
    }

    pub fn look(&mut self) -> io::Result<Seen> {
        let now = self.read_keys()?;
        let mut link = lock(&self.link);
        let windows = link.ask(&[DEFAULT_LAYER], 1)?[1] >= WINDOWS as u8;
        let (glow, playing) = match &link.own {
            Some(own) => (own.glow, true),
            None => (link.read_glow()?, false),
        };
        drop(link);
        let restorable = self.copy().is_some_and(|old| old != now);
        let codes = now.chunks(ROWS * COLS).map(|layer| keys().iter().map(|k| layer[k.at]).collect()).collect();
        Ok(Seen { firmware: self.firmware.clone(), codes, windows, restorable, glow, playing, each_key: self.each_key })
    }

    /// What is at each place of each layer, which are more than there are keys.
    fn read_keys(&self) -> io::Result<Vec<Code>> {
        let mut link = lock(&self.link);
        let count = LAYERS * ROWS * COLS;
        let mut codes = Vec::with_capacity(count);
        for first in (0..count).step_by(CODES) {
            let some = CODES.min(count - first);
            let [high, low] = (first as u16 * 2).to_be_bytes();
            let reply = link.ask(&[GET_KEYS, high, low, some as u8 * 2], 4)?;
            codes.extend(reply[4..4 + some * 2].as_chunks().0.iter().map(|c| Code(u16::from_be_bytes(*c))));
        }
        Ok(codes)
    }

    fn write_key(&self, place: usize, code: Code) -> io::Result<()> {
        let (layer, row, col) = (place / (ROWS * COLS), place / COLS % ROWS, place % COLS);
        let at = [layer as u8, row as u8, col as u8];
        let [high, low] = code.0.to_be_bytes();
        let mut link = lock(&self.link);
        link.ask(&[SET_KEY, at[0], at[1], at[2], high, low], 6)?;
        let reply = link.ask(&[GET_KEY, at[0], at[1], at[2]], 4)?;
        if reply[4..6] == [high, low] { Ok(()) } else { Err(refused()) }
    }

    pub fn assign(&mut self, changes: &[Change]) -> io::Result<Seen> {
        let now = self.read_keys()?;
        let keys = keys();
        for (layer, key, code) in changes {
            let Some(place) = keys.get(*key).map(|k| layer * ROWS * COLS + k.at).filter(|p| *p < now.len()) else { continue };
            if now[place] != *code {
                self.keep_copy(&now)?;
                self.write_key(place, *code)?;
            }
        }
        self.look()
    }

    /// Puts the keys back to what they did before this app first changed one.
    pub fn restore(&mut self) -> io::Result<Seen> {
        let old = self.copy().ok_or_else(|| io::Error::other("there is no copy of the old keys"))?;
        for (place, (old, now)) in old.iter().zip(self.read_keys()?).enumerate() {
            if *old != now {
                self.write_key(place, *old)?;
            }
        }
        self.look()
    }

    fn copy_file(&self) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join("k2-max-keys.json"))
    }

    fn copy(&self) -> Option<Vec<Code>> {
        let codes: Vec<Code> = serde_json::from_slice(&fs::read(self.copy_file()?).ok()?).ok()?;
        (codes.len() == LAYERS * ROWS * COLS).then_some(codes)
    }

    fn keep_copy(&self, codes: &[Code]) -> io::Result<()> {
        if self.copy().is_some() {
            return Ok(());
        }
        let failed = |e: io::Error| io::Error::other(format!("no copy of the old keys could be made: {e}"));
        let file = self.copy_file().ok_or_else(|| failed(io::Error::other("no home directory")))?;
        let made = file.parent().map_or(Ok(()), fs::create_dir_all);
        made.and_then(|()| fs::write(file, serde_json::to_vec(codes)?)).map_err(failed)
    }

    /// Changes the lighting the keyboard plays by itself. Saved, it also stays over 2.4 GHz and
    /// Bluetooth; until then it just shows, unless the app is playing.
    pub fn set_glow(&mut self, glow: Glow, save: bool) -> io::Result<()> {
        let mut link = lock(&self.link);
        let Some(own) = &mut link.own else { return link.write_glow(&glow, save) };
        own.glow = glow;
        if !save {
            return Ok(());
        }
        if let (Some(file), Ok(json)) = (&link.file, serde_json::to_vec(&link.own)) {
            fs::write(file, json)?;
        }
        link.write_glow(&glow, true)?;
        link.enter()
    }
}

/// Shortest time between colors. Twice as fast works, but the keyboard has typing to do as well.
const FRAME: Duration = Duration::from_millis(50);
/// How often to check that the colors still show, as the keyboard's own keys can change its effect.
const LOOK: Duration = Duration::from_secs(1);

pub struct Lights {
    link: Arc<Mutex<Link>>,
    /// The hue and saturation each key was given, and whether it is lit or dark. Empty before that.
    shown: Vec<[u8; 2]>,
    groups: Vec<u8>,
    looked: Instant,
}

/// The keyboard has one brightness for all keys, so this is the brightest one's. Each other key is
/// either as bright or dark, whichever is closer.
fn split(colors: &[Rgb]) -> (Vec<[u8; 2]>, Vec<u8>, u8) {
    let all: Vec<[u8; 3]> = colors.iter().map(|c| hsv(*c)).collect();
    let value = all.iter().map(|c| c[2]).max().unwrap_or(0);
    let dark = |v: u8| u8::from(v == 0 || u16::from(v) * 2 < u16::from(value));
    (all.iter().map(|c| [c[0], c[1]]).collect(), all.iter().map(|c| dark(c[2])).collect(), value)
}

impl Driver for Lights {
    fn set(&mut self, _: u8, colors: &[Rgb], _: bool) -> io::Result<()> {
        if colors.len() != KEY_COUNT {
            return Ok(());
        }
        let (tints, groups, value) = split(colors);
        let mut link = lock(&self.link);
        let mut fresh = link.own.is_none() || self.shown.is_empty();
        if !fresh && self.looked.elapsed() >= LOOK {
            self.looked = Instant::now();
            fresh = link.setting(EFFECT)?[0] != GROUPED || link.setting(BRIGHTNESS)?[0] != link.value;
        }
        if fresh {
            link.take_over()?;
            self.shown.clear();
            self.groups.clear();
        }
        for (i, some) in tints.chunks(COLORS).enumerate() {
            let first = i * COLORS;
            // What a dark key would have doesn't matter.
            let same = |(n, tint): (usize, &[u8; 2])| groups[first + n] == 1 || self.shown.get(first + n) == Some(tint);
            if !some.iter().enumerate().all(same) || fresh {
                link.set_colors(first, &some.iter().map(|[h, s]| [*h, *s, 255]).collect::<Vec<_>>())?;
                self.shown.resize(KEY_COUNT, [0; 2]);
                self.shown[first..first + some.len()].copy_from_slice(some);
            }
        }
        if self.groups != groups {
            link.set_groups(&groups)?;
            self.groups = groups;
        }
        if fresh {
            link.value = value;
            link.enter()?;
        } else if link.value != value && value > 0 {
            link.value = value;
            link.set_brightness(value)?;
        }
        Ok(())
    }

    fn pause(&self) -> Duration {
        FRAME
    }

    /// It does keep them, but this way they come back after its own keys change the effect.
    fn keeps(&self, _: &[Rgb]) -> bool {
        false
    }

    fn release(&mut self) {
        let _ = lock(&self.link).give_back();
        self.shown.clear();
    }
}

/// Hue, saturation and brightness, a byte each.
fn hsv([r, g, b]: Rgb) -> [u8; 3] {
    let [fr, fg, fb] = [r, g, b].map(f32::from);
    let (max, min) = (fr.max(fg).max(fb), fr.min(fg).min(fb));
    let range = max - min;
    if range == 0.0 {
        return [0, 0, max as u8];
    }
    let sixth = if max == fr { ((fg - fb) / range).rem_euclid(6.0) } else if max == fg { (fb - fr) / range + 2.0 } else { (fr - fg) / range + 4.0 };
    [(sixth * 255.0 / 6.0).round() as u8, (range / max * 255.0).round() as u8, max as u8]
}

/// The way back, as the keyboard does it.
fn rgb([h, s, v]: [u8; 3]) -> Rgb {
    if s == 0 {
        return [v; 3];
    }
    let (h, s, v) = (u32::from(h), u32::from(s), u32::from(v));
    let sixth = h * 6 / 255;
    let rest = (h * 2 - sixth * 85) * 3;
    let p = (v * (255 - s)) >> 8;
    let q = (v * (255 - ((s * rest) >> 8))) >> 8;
    let t = (v * (255 - ((s * 255u32.saturating_sub(rest)) >> 8))) >> 8;
    let (r, g, b) = match sixth {
        0 | 6 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [r as u8, g as u8, b as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_has_every_key_once_and_fills_each_row() {
        let keys = keys();
        assert_eq!(keys.len(), KEY_COUNT);
        let mut at: Vec<_> = keys.iter().map(|k| k.at).collect();
        assert!(at.is_sorted(), "lights are numbered row by row");
        at.dedup();
        assert_eq!(at.len(), KEY_COUNT);
        for row in 0..ROWS {
            let last = keys.iter().rfind(|k| k.row == row).unwrap();
            assert_eq!(last.x + last.width, COLS as f32, "row {row}");
        }
        assert!(places().iter().flatten().all(|p| (0.0..=1.0).contains(p)));
    }

    #[test]
    fn colors_survive_the_way_the_keyboard_counts_them() {
        for color in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255], [124, 58, 237], [0, 213, 255], [255, 106, 0], [255, 0, 160]] {
            let back = rgb(hsv(color));
            for (a, b) in color.iter().zip(back) {
                assert!(a.abs_diff(b) <= 8, "{color:?} became {back:?}");
            }
        }
        for h in 0..=255 {
            rgb([h, 255, 255]); // Must not overflow.
        }
    }

    #[test]
    fn keys_are_lit_or_dark_around_one_brightness() {
        let (tints, groups, value) = split(&[[200, 0, 0], [0, 110, 0], [0, 0, 90], [0, 0, 0]]);
        assert_eq!((groups, value), (vec![0, 0, 1, 1], 200));
        assert_eq!(tints[0], [0, 255]);
        let (_, groups, value) = split(&[[0; 3]; 3]);
        assert_eq!((groups, value), (vec![1; 3], 0), "all dark");
    }

    #[test]
    fn codes_are_built_read_and_named() {
        for (code, modifiers, key, name) in [
            (0x0004, 0, 0x04, "A"),
            (0x0506, 5, 0x06, "Ctrl + Alt + C"),
            (0x00e1, 2, 0, "Shift"),
            (0x0300, 3, 0, "Ctrl + Shift"),
            (0x00e6, 0, 0xe6, "Right Alt"),
        ] {
            assert_eq!(Code::of(modifiers, key), Code(code));
            assert_eq!(Code(code).parts(), Some((modifiers, key)), "{name}");
            assert_eq!(Code(code).name(), name);
        }
        for (code, name) in [(0x5223, "Fn (hold)"), (0x7e0e, "2.4 GHz"), (0xae, "Play / pause"), (0x7702, "Macro 3"), (0x1404, "Function 0x1404")] {
            assert_eq!((Code(code).parts(), Code(code).name().as_str()), (None, name));
        }
        assert_eq!((special(2)[0].0, special(0)[0].0), (Code(0x5223), Code(0x5221)), "Fn leads to the layer next to it");
        let fixed = [&MEDIA[..], &MOUSE, &special(0).iter().map(|(c, _)| (*c, "")).collect::<Vec<_>>()].concat();
        let names: Vec<String> = key_choices().into_iter().map(|k| k.1).chain(fixed.iter().map(|(c, _)| c.name())).collect();
        for (long, _) in SHORT {
            assert!(names.iter().any(|n| n == long), "{long} is no name");
        }
    }
}
