//! Settings, saved to `~/.config/nos-control/config.json`. Anything still `None` has never been set
//! here, and the app leaves the device's own setting alone.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{env, fs, io};

use serde::{Deserialize, Serialize};

use crate::effects::{Light, Rgb};
use crate::hw::kraken::Channel;
use crate::hw::mystic::MAX_LEDS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    Quiet,
    Balanced,
    Performance,
    Fixed,
    Custom,
}

impl Profile {
    pub const ALL: [Profile; 5] =
        [Profile::Quiet, Profile::Balanced, Profile::Performance, Profile::Fixed, Profile::Custom];

    pub fn name(self) -> &'static str {
        match self {
            Profile::Quiet => "Quiet",
            Profile::Balanced => "Balanced",
            Profile::Performance => "High",
            Profile::Fixed => "Fixed",
            Profile::Custom => "Custom",
        }
    }
}

/// Coolant temperatures the curve points sit at, in °C.
pub const POINTS: [u8; 6] = [25, 30, 35, 40, 45, 50];
/// Temperatures the same points sit at for motherboard fans, which follow the hotter of CPU and GPU.
pub const BOARD_POINTS: [u8; 6] = [40, 50, 60, 70, 80, 90];
/// Motherboard fans always run at full speed from here.
pub const BOARD_FULL: u8 = 95;
/// First and last coolant temperature the cooler's own curve covers.
const FIRST: u8 = 20;
const LAST: u8 = 59;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cooling {
    pub profile: Profile,
    pub fixed: u8,
    pub custom: [u8; 6],
}

impl Cooling {
    pub fn new(channel: Channel) -> Cooling {
        Cooling {
            profile: Profile::Balanced,
            fixed: if channel == Channel::Pump { 80 } else { 50 },
            custom: preset(channel, Profile::Balanced),
        }
    }

    /// The lowest duty allowed. The pump must keep moving, or the coolant sensor stops
    /// reflecting how hot the CPU is.
    pub fn min(channel: Channel) -> u8 {
        if channel == Channel::Pump { 40 } else { 0 }
    }

    pub fn points(&self, channel: Channel) -> [u8; 6] {
        match self.profile {
            Profile::Fixed => [self.fixed; 6],
            Profile::Custom => self.custom,
            preset_name => preset(channel, preset_name),
        }
    }

    /// Switches profile. A custom curve starts from whatever preset was running.
    pub fn pick(&mut self, channel: Channel, profile: Profile) {
        if profile == Profile::Custom && !matches!(self.profile, Profile::Custom | Profile::Fixed) {
            self.custom = self.points(channel);
        }
        self.profile = profile;
    }

    /// Sets one custom point. Hotter never gets less cooling, so its neighbors move along.
    pub fn set_point(&mut self, i: usize, duty: u8) {
        self.custom[i] = duty;
        self.custom[..i].iter_mut().for_each(|d| *d = (*d).min(duty));
        self.custom[i + 1..].iter_mut().for_each(|d| *d = (*d).max(duty));
    }

    /// Speed for a motherboard fan at this CPU or GPU temperature.
    pub fn board_duty(&self, celsius: f32) -> u8 {
        let points = self.points(Channel::Fan);
        if celsius >= f32::from(BOARD_FULL) {
            return 100;
        }
        let Some(hi) = BOARD_POINTS.iter().position(|p| f32::from(*p) >= celsius) else { return points[5] };
        if hi == 0 {
            return points[0];
        }
        let (t0, d0) = (f32::from(BOARD_POINTS[hi - 1]), f32::from(points[hi - 1]));
        let (t1, d1) = (f32::from(BOARD_POINTS[hi]), f32::from(points[hi]));
        (d0 + (d1 - d0) * (celsius - t0) / (t1 - t0)).round() as u8
    }

    /// Duty for each °C from 20 to 59. Always reaches 100% at 59 °C, so a low setting can't
    /// cook the CPU; the cooler enforces this itself.
    pub fn curve(&self, channel: Channel) -> [u8; 40] {
        let points = self.points(channel);
        let last = POINTS.len() - 1;
        std::array::from_fn(|i| {
            let t = FIRST + i as u8;
            let duty = if t >= LAST {
                100
            } else if t <= POINTS[0] {
                points[0]
            } else if t >= POINTS[last] {
                if self.profile == Profile::Fixed {
                    points[last]
                } else {
                    lerp(t, (POINTS[last], points[last]), (LAST, 100))
                }
            } else {
                let hi = POINTS.iter().position(|p| *p >= t).unwrap_or(last);
                lerp(t, (POINTS[hi - 1], points[hi - 1]), (POINTS[hi], points[hi]))
            };
            duty.clamp(Self::min(channel), 100)
        })
    }
}

fn lerp(t: u8, (t0, d0): (u8, u8), (t1, d1): (u8, u8)) -> u8 {
    let f = f32::from(t - t0) / f32::from(t1 - t0);
    (f32::from(d0) + (f32::from(d1) - f32::from(d0)) * f).round() as u8
}

fn preset(channel: Channel, profile: Profile) -> [u8; 6] {
    match (channel, profile) {
        (Channel::Pump, Profile::Quiet) => [50, 55, 60, 70, 85, 100],
        (Channel::Pump, Profile::Performance) => [80, 85, 90, 100, 100, 100],
        (Channel::Pump, _) => [60, 65, 75, 85, 95, 100],
        (Channel::Fan, Profile::Quiet) => [20, 25, 30, 45, 65, 90],
        (Channel::Fan, Profile::Performance) => [40, 50, 65, 80, 95, 100],
        (Channel::Fan, _) => [25, 30, 40, 60, 80, 100],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Cpu,
    Gpu,
    Coolant,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::Cpu, Source::Gpu, Source::Coolant];

    pub fn name(self) -> &'static str {
        match self {
            Source::Cpu => "CPU",
            Source::Gpu => "GPU",
            Source::Coolant => "Coolant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Screen {
    /// The cooler's built-in coolant screen.
    BuiltIn,
    /// Live temperatures drawn by this app, so only while it runs.
    Temperatures,
    /// An image or GIF.
    Media(PathBuf),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub pump: Option<Cooling>,
    pub fan: Option<Cooling>,
    /// Motherboard fans by channel number. Any not listed are left to the BIOS.
    pub board: BTreeMap<u8, Cooling>,
    /// Keyed by zone, such as `kraken:0`.
    pub lights: BTreeMap<String, Light>,
    /// LEDs on each motherboard header. Any not listed shows one color at a time.
    pub header_leds: BTreeMap<u8, u8>,
    pub screen: Option<Screen>,
    pub sources: Vec<Source>,
    pub accent: Rgb,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            pump: None,
            fan: None,
            board: BTreeMap::new(),
            lights: BTreeMap::new(),
            header_leds: BTreeMap::new(),
            screen: None,
            sources: Source::ALL.to_vec(),
            accent: [0x7c, 0x3a, 0xed],
        }
    }
}

impl Config {
    pub fn leds_on_header(&self, header: u8) -> u8 {
        self.header_leds.get(&header).copied().unwrap_or(1).clamp(1, MAX_LEDS)
    }

    pub fn cooling(&self, channel: Channel) -> Option<&Cooling> {
        match channel {
            Channel::Pump => self.pump.as_ref(),
            Channel::Fan => self.fan.as_ref(),
        }
    }

    fn dir() -> io::Result<PathBuf> {
        let base = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        base.or_else(|| env::home_dir().map(|h| h.join(".config")))
            .map(|b| b.join("nos-control"))
            .ok_or_else(|| io::Error::other("no home directory"))
    }

    fn path() -> io::Result<PathBuf> {
        Ok(Self::dir()?.join("config.json"))
    }

    /// Where copies of a mouse's old buttons are kept.
    pub fn mouse_dir() -> io::Result<PathBuf> {
        Ok(Self::dir()?.join("mouse"))
    }

    /// The same for a keyboard's old keys, and its own lighting.
    pub fn keyboard_dir() -> io::Result<PathBuf> {
        Ok(Self::dir()?.join("keyboard"))
    }

    /// Where added effects are kept.
    pub fn effects_dir() -> io::Result<PathBuf> {
        Ok(Self::dir()?.join("effects"))
    }

    /// Missing settings are normal; unreadable ones are an error, so they aren't overwritten.
    pub fn load() -> io::Result<Config> {
        let path = Self::path()?;
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::other(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let path = Self::path()?;
        fs::create_dir_all(path.parent().expect("has a parent"))?;
        let partial = path.with_extension("json.partial");
        fs::write(&partial, serde_json::to_vec_pretty(self)?)?;
        fs::rename(partial, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_ends_at_full_speed_and_never_stops_the_pump() {
        for channel in [Channel::Pump, Channel::Fan] {
            for profile in Profile::ALL {
                let c = Cooling { profile, fixed: 0, custom: [0; 6] };
                let curve = c.curve(channel);
                assert_eq!(curve[39], 100);
                assert!(curve.iter().all(|d| *d >= Cooling::min(channel) && *d <= 100));
            }
        }
    }

    #[test]
    fn motherboard_fans_follow_their_points_and_go_full_when_hot() {
        let mut c = Cooling::new(Channel::Fan);
        for (t, duty) in BOARD_POINTS.iter().zip(c.points(Channel::Fan)) {
            assert_eq!(c.board_duty(f32::from(*t)), duty);
        }
        assert_eq!((c.board_duty(20.0), c.board_duty(65.0)), (25, 50));
        c.profile = Profile::Fixed;
        assert_eq!((c.board_duty(90.0), c.board_duty(95.0)), (50, 100));
        c.set_point(3, 10);
        assert_eq!(c.custom, [10, 10, 10, 10, 80, 100]);
    }

    #[test]
    fn settings_survive_saving_and_older_files_still_load() {
        let mut c = Config::default();
        c.board.insert(3, Cooling::new(Channel::Fan));
        c.header_leds.insert(2, 36);
        let back: Config = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(back.board, c.board);
        assert_eq!([0, 1, 2, 3].map(|h| back.leds_on_header(h)), [1, 1, 36, 1]);
        assert!(serde_json::from_str::<Config>("{\"pump\": null}").unwrap().board.is_empty());
    }

    #[test]
    fn curves_pass_through_their_points_and_rise() {
        let c = Cooling::new(Channel::Fan);
        let curve = c.curve(Channel::Fan);
        for (t, duty) in POINTS.iter().zip(c.points(Channel::Fan)) {
            assert_eq!(curve[usize::from(t - FIRST)], duty);
        }
        assert!(curve.is_sorted());
    }
}
