//! Lighting effects. Every one is a REXF file: the built-in ones, and any the user adds.
//!
//! REXF describes colors by place and time, so the app works out each LED's color itself. See
//! <https://github.com/Aspenini/ConjureRGB/tree/master/spec/rexf>.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Instant;
use std::{fs, io};

use rexf::{Color, Document, LoopMode, Parameter, ParameterKind, Sampler, Stop, Value, Values};
use serde::{Deserialize, Serialize};

pub type Rgb = [u8; 3];
/// A place on the effect's canvas, from (0, 0) at the top left to (1, 1).
pub type Place = [f64; 2];

const BUILT_IN: [&str; 22] = [
    include_str!("../assets/effects/static.rexf"),
    include_str!("../assets/effects/breathing.rexf"),
    include_str!("../assets/effects/color-cycle.rexf"),
    include_str!("../assets/effects/rainbow.rexf"),
    include_str!("../assets/effects/gradient.rexf"),
    include_str!("../assets/effects/wave.rexf"),
    include_str!("../assets/effects/sequence.rexf"),
    include_str!("../assets/effects/neon-shift.rexf"),
    include_str!("../assets/effects/aurora.rexf"),
    include_str!("../assets/effects/ocean.rexf"),
    include_str!("../assets/effects/sunset.rexf"),
    include_str!("../assets/effects/ember.rexf"),
    include_str!("../assets/effects/fire.rexf"),
    include_str!("../assets/effects/starlight.rexf"),
    include_str!("../assets/effects/rain.rexf"),
    include_str!("../assets/effects/storm.rexf"),
    include_str!("../assets/effects/comet.rexf"),
    include_str!("../assets/effects/scanner.rexf"),
    include_str!("../assets/effects/ripple.rexf"),
    include_str!("../assets/effects/plasma.rexf"),
    include_str!("../assets/effects/heartbeat.rexf"),
    include_str!("../assets/effects/off.rexf"),
];

const STATIC: &str = "org.conjurergb.static";
const OFF: &str = "local.nos_control.off";
/// The parameter most one-color effects share, so a color survives switching between them.
const COLOR: &str = "color";

/// Playback rates, slowest to fastest.
const RATES: [f64; 5] = [0.25, 0.5, 1.0, 1.75, 3.0];
pub const NORMAL: u8 = 2;

#[derive(Debug, PartialEq)]
pub struct Effect {
    /// The built-in effect's own id, or the file name of an added one.
    pub id: String,
    pub document: Document,
}

impl Effect {
    pub fn name(&self) -> &str {
        &self.document.metadata.name
    }
}

#[derive(Clone)]
pub struct Library(Arc<Vec<Arc<Effect>>>);

impl Library {
    pub fn built_in() -> Library {
        static BUILT: LazyLock<Library> = LazyLock::new(|| {
            let effect = |source: &&str| {
                let document = Document::from_json(source).expect("built-in effects are valid");
                let id = document.metadata.id.clone().expect("built-in effects have ids");
                Arc::new(Effect { id, document })
            };
            Library(Arc::new(BUILT_IN.iter().map(effect).collect()))
        });
        BUILT.clone()
    }

    /// The built-in effects and those in `dir`, with a line about each file that can't be used.
    pub fn load(dir: &Path) -> (Library, Vec<String>) {
        let mut effects = Library::built_in().0.to_vec();
        let mut problems = Vec::new();
        let mut files: Vec<PathBuf> =
            fs::read_dir(dir).map(|entries| entries.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        files.retain(|p| is_effect(p));
        files.sort();
        for path in files {
            match read(&path) {
                Ok((_, document)) => effects.push(Arc::new(Effect { id: file_name(&path), document })),
                Err(e) => problems.push(format!("The effect {} can't be used: {e}", file_name(&path))),
            }
        }
        (Library(Arc::new(effects)), problems)
    }

    /// Checks an effect file, copies it into `dir` and returns its id.
    pub fn import(&mut self, dir: &Path, path: &Path) -> Result<String, String> {
        let (source, document) = read(path)?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut id = format!("{stem}.{}", rexf::EXTENSION);
        let mut n = 1;
        // The same file again is the same effect; a different one needs a name of its own.
        loop {
            match fs::read_to_string(dir.join(&id)) {
                Ok(there) if there == source => break,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let partial = dir.join(format!("{id}.partial"));
                    fs::create_dir_all(dir)
                        .and_then(|()| fs::write(&partial, &source))
                        .and_then(|()| fs::rename(&partial, dir.join(&id)))
                        .map_err(|e| format!("it could not be copied: {e}"))?;
                    break;
                }
                _ => {
                    n += 1;
                    id = format!("{stem}-{n}.{}", rexf::EXTENSION);
                }
            }
        }
        let effects = Arc::make_mut(&mut self.0);
        effects.retain(|e| e.id != id);
        effects.push(Arc::new(Effect { id: id.clone(), document }));
        Ok(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Effect> {
        self.0.iter().map(|e| &**e)
    }

    pub fn get(&self, id: &str) -> Option<&Effect> {
        self.iter().find(|e| e.id == id)
    }
}

pub fn is_effect(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(rexf::EXTENSION))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn read(path: &Path) -> Result<(String, Document), String> {
    // Checked first, so that a huge file is never read into memory.
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > rexf::MAX_BYTES as u64 {
        return Err("it is larger than 1 MiB".into());
    }
    let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let document = Document::from_json(&source).map_err(|e| e.to_string())?;
    Ok((source, document))
}

/// What one light shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Saved")]
pub struct Light {
    /// An [`Effect::id`].
    pub effect: String,
    /// The effect's settings that were changed from their defaults.
    pub values: Values,
    /// 0 (slowest) to 4 (fastest).
    pub speed: u8,
}

impl Default for Light {
    fn default() -> Self {
        Light::one_color([0x7c, 0x3a, 0xed])
    }
}

impl Light {
    pub fn one_color(rgb: Rgb) -> Light {
        Light { effect: STATIC.into(), values: Values::from([(COLOR.into(), color_value(rgb))]), speed: NORMAL }
    }

    /// Switches effect. A chosen color is kept; everything else starts from the new effect's own look.
    pub fn pick(&mut self, effect: &str) {
        self.effect = effect.into();
        self.values.retain(|id, _| id == COLOR);
    }

    /// The value in use for one of the effect's parameters.
    pub fn value(&self, parameter: &Parameter) -> Value {
        let chosen = self.values.get(&parameter.id).filter(|v| parameter.accepts(v));
        chosen.cloned().unwrap_or_else(|| parameter.default_value())
    }

    /// The colors a parameter holds; empty for one that isn't about colors.
    pub fn colors(&self, parameter: &Parameter) -> Vec<Rgb> {
        match (&parameter.kind, self.value(parameter)) {
            (ParameterKind::Color { .. }, Value::Text(hex)) => hex.parse().map(Color::to_rgb8).into_iter().collect(),
            (ParameterKind::Palette { .. }, Value::Stops(stops)) => stops.iter().map(|s| s.color.to_rgb8()).collect(),
            _ => Vec::new(),
        }
    }

    pub fn set_color(&mut self, parameter: &Parameter, i: usize, rgb: Rgb) {
        let value = match self.value(parameter) {
            Value::Stops(mut stops) => {
                let Some(stop) = stops.get_mut(i) else { return };
                stop.color = Color::from_rgb8(rgb);
                Value::Stops(stops)
            }
            _ => color_value(rgb),
        };
        self.values.insert(parameter.id.clone(), value);
    }

    pub fn add_color(&mut self, parameter: &Parameter, rgb: Rgb) {
        if let Value::Stops(mut stops) = self.value(parameter) {
            let at = stops.last().and_then(|s| s.at);
            stops.push(Stop { color: Color::from_rgb8(rgb), at });
            self.values.insert(parameter.id.clone(), Value::Stops(stops));
        }
    }

    pub fn remove_color(&mut self, parameter: &Parameter, i: usize) {
        if let Value::Stops(mut stops) = self.value(parameter)
            && i < stops.len()
        {
            stops.remove(i);
            self.values.insert(parameter.id.clone(), Value::Stops(stops));
        }
    }
}

fn color_value(rgb: Rgb) -> Value {
    Value::Text(Color::from_rgb8(rgb).to_string())
}

/// A light as saved, now or by versions that used the devices' own effects.
#[derive(Deserialize)]
struct Saved {
    effect: String,
    #[serde(default)]
    values: Values,
    speed: u8,
    /// Only in old files.
    colors: Option<Vec<Rgb>>,
    #[serde(default)]
    reverse: bool,
}

impl From<Saved> for Light {
    fn from(saved: Saved) -> Light {
        let Some(colors) = saved.colors else {
            return Light { effect: saved.effect, values: saved.values, speed: saved.speed };
        };
        let first = color_value(colors.first().copied().unwrap_or_default());
        let one = |name: &str| (name.to_owned(), vec![(COLOR, first.clone())]);
        let several = |name: &str| {
            let stops = colors.iter().map(|c| Color::from_rgb8(*c).into()).collect();
            if colors.len() < 2 { one("breathing") } else { (name.to_owned(), vec![("colors", Value::Stops(stops))]) }
        };
        let (name, values) = match saved.effect.as_str() {
            "Off" => return Light { effect: OFF.into(), values: Values::new(), speed: saved.speed },
            "Breathing" | "Pulse" => one("breathing"),
            "Fading" | "Alternating" => several("sequence"),
            "Marquee" => several("wave"),
            "StarryNight" => ("starlight".into(), vec![("stars", first)]),
            "Candle" => one("breathing"),
            "SpectrumWave" | "RainbowPulse" => ("color-cycle".into(), vec![]),
            "RainbowFlow" | "SuperRainbow" => {
                let left = saved.reverse.then(|| ("direction", Value::Text("left".into())));
                ("rainbow".into(), left.into_iter().collect())
            }
            _ => one("static"),
        };
        let values = values.into_iter().map(|(id, v)| (id.to_owned(), v)).collect();
        Light { effect: format!("org.conjurergb.{name}"), values, speed: saved.speed }
    }
}

/// An effect being played.
pub struct Show {
    sampler: Sampler,
    rate: f64,
    start: Instant,
    /// Seconds after which it stands still, for effects that end.
    ends: Option<f64>,
}

impl Show {
    pub fn new(effect: &Effect, light: &Light) -> Result<Show, String> {
        /// Endless effects count from here, so the same one is in step on every light.
        static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
        let document = &effect.document;
        let sampler = Sampler::new(document, &light.values).map_err(|e| e.to_string())?;
        let passes = match document.looping.mode {
            LoopMode::Once => Some(1),
            _ => document.looping.count,
        };
        let ends = if sampler.is_animated() { passes.map(|n| f64::from(n) * document.duration) } else { Some(0.0) };
        Ok(Show {
            sampler,
            rate: RATES[usize::from(light.speed.min(4))],
            start: if ends.is_some() { Instant::now() } else { *EPOCH },
            ends,
        })
    }

    pub fn animated(&self) -> bool {
        self.ends != Some(0.0)
    }

    fn time(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.start).as_secs_f64() * self.rate
    }

    /// Whether the colors still change after `now`.
    pub fn moves(&self, now: Instant) -> bool {
        self.ends.is_none_or(|end| self.time(now) < end)
    }

    pub fn colors(&mut self, now: Instant, places: &[Place]) -> Vec<Rgb> {
        self.sampler.set_time(self.time(now));
        places.iter().map(|[x, y]| self.sampler.rgb8(*x, *y)).collect()
    }
}

#[cfg(test)]
pub mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn built_in_effects_are_clean_and_have_their_own_ids() {
        let library = Library::built_in();
        for source in BUILT_IN {
            let (document, issues) = Document::check(source).unwrap();
            assert!(issues.is_empty(), "{}: {issues:?}", document.metadata.name);
            assert!(document.extensions_used.is_empty(), "nothing here feeds extensions");
        }
        let mut ids: Vec<_> = library.iter().map(|e| &e.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), BUILT_IN.len());
        assert!(library.get(STATIC).is_some() && library.get(OFF).is_some());
    }

    #[test]
    fn old_settings_become_effects() {
        let library = Library::built_in();
        let old = |effect: &str, colors: &str, reverse: bool| {
            let json = format!(r#"{{"effect":"{effect}","colors":{colors},"speed":3,"reverse":{reverse}}}"#);
            serde_json::from_str::<Light>(&json).unwrap()
        };
        for name in [
            "Off", "Static", "Breathing", "Fading", "Pulse", "Alternating", "Marquee", "StarryNight", "Candle",
            "SpectrumWave", "RainbowFlow", "SuperRainbow", "RainbowPulse",
        ] {
            let light = old(name, "[[4,0,5],[1,2,3]]", true);
            let effect = library.get(&light.effect).unwrap_or_else(|| panic!("{name}"));
            for (id, value) in &light.values {
                let p = effect.document.parameters.iter().find(|p| p.id == *id).unwrap_or_else(|| panic!("{name}: {id}"));
                assert!(p.accepts(value), "{name}: {id}");
            }
            // And they are saved in the new form from then on.
            let back: Light = serde_json::from_str(&serde_json::to_string(&light).unwrap()).unwrap();
            assert_eq!((back, light.speed), (light, 3));
        }
        assert_eq!(old("Static", "[[4,0,5]]", false), Light { speed: 3, ..Light::one_color([4, 0, 5]) });
    }

    #[test]
    fn shows_follow_time_speed_and_place() {
        let library = Library::built_in();
        let mut light = Light::one_color([10, 20, 30]);
        let show = |light: &Light| Show::new(library.get(&light.effect).unwrap(), light).unwrap();
        let mut still = show(&light);
        assert!(!still.moves(Instant::now()));
        assert_eq!(still.colors(Instant::now(), &[[0.0, 0.0], [1.0, 1.0]]), [[10, 20, 30]; 2]);

        light.pick("org.conjurergb.rainbow");
        let mut rainbow = show(&light);
        let later = rainbow.start + Duration::from_secs(2);
        assert!(rainbow.moves(later));
        let across = rainbow.colors(later, &[[0.0, 0.5], [0.5, 0.5]]);
        assert_ne!(across[0], across[1]);
        light.speed = 4;
        assert_ne!(show(&light).colors(later, &[[0.0, 0.5]]), rainbow.colors(later, &[[0.0, 0.5]]));
    }

    #[test]
    fn a_color_survives_switching_effects_but_other_settings_do_not() {
        let mut light = Light::one_color([1, 2, 3]);
        light.values.insert("background".into(), color_value([9; 3]));
        light.pick("org.conjurergb.comet");
        assert_eq!(light.values, Light::one_color([1, 2, 3]).values);
    }

    #[test]
    fn colors_can_be_changed_added_and_removed() {
        let library = Library::built_in();
        let parameter = &library.get("org.conjurergb.wave").unwrap().document.parameters[0];
        let mut light = Light::default();
        light.pick("org.conjurergb.wave");
        light.set_color(parameter, 1, [1, 2, 3]);
        light.add_color(parameter, [4, 5, 6]);
        light.remove_color(parameter, 0);
        assert_eq!(light.colors(parameter), [[1, 2, 3], [4, 5, 6]]);
    }

    #[test]
    fn added_effects_are_copied_checked_and_found_again() {
        let root = std::env::temp_dir().join(format!("nos-control-effects-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("effects");
        fs::create_dir_all(&root).unwrap();
        let write = |name: &str, color: &str| {
            let path = root.join(name);
            let source = format!(
                r#"{{"rexf":"1.0","metadata":{{"name":"Mine"}},"duration":1,"layers":[{{"type":"solid","color":"{color}"}}]}}"#
            );
            fs::write(&path, source).unwrap();
            path
        };
        let (mut library, problems) = Library::load(&dir);
        assert!(problems.is_empty(), "no folder yet is normal");
        assert_eq!(library.import(&dir, &write("mine.rexf", "#ff0000")).unwrap(), "mine.rexf");
        assert_eq!(library.import(&dir, &root.join("mine.rexf")).unwrap(), "mine.rexf", "added twice");
        assert_eq!(library.import(&dir, &write("mine.rexf", "#00ff00")).unwrap(), "mine-2.rexf");
        assert!(library.import(&dir, &write("bad.rexf", "red")).is_err());
        assert_eq!(library.iter().count(), BUILT_IN.len() + 2);

        fs::write(dir.join("broken.rexf"), "nope").unwrap();
        let (again, problems) = Library::load(&dir);
        fs::remove_dir_all(&root).unwrap();
        assert!(again.get("mine-2.rexf").is_some());
        assert_eq!(problems.len(), 1);
    }
}
