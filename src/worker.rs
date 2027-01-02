//! The one thread that talks to the devices. The window sends it settings and receives snapshots,
//! so slow USB transfers never stall the interface.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use image::RgbaImage;

use crate::config::{Config, Cooling, Profile, Screen, Source};
use crate::effects::{Library, Light, Rgb, Show};
use crate::hw::board::{Board, Fan};
use crate::hw::gpu::{self, Gpu};
use crate::hw::headset::{self, Headset};
use crate::hw::hid::{self, Hid};
use crate::hw::hidpp::asleep;
use crate::hw::keyboard::{self, Glow, Keyboard, Seen};
use crate::hw::kraken::{self, Asset, Channel, Kraken, Panel, Status};
use crate::hw::lights::{self, Accessory, Nzxt};
use crate::hw::mouse::{Buttons, Change, Mouse};
use crate::hw::mystic::{self, Mystic};
use crate::hw::sensors::Sensors;
use crate::lcd::{self, Media, Reading};
use crate::stage::{Driver, Layout, Stage};

const CONTROLLER_PIDS: [u16; 2] = [0x2021, 0x2012];
/// Devices with lights, as they start the ids of their zones.
const KRAKEN: &str = "kraken";
const CONTROLLER: &str = "controller";
const GPU: &str = "gpu";
const BOARD: &str = "board";
const HEADSET: &str = "headset";
const MOUSE: &str = "mouse";
const KEYBOARD: &str = "keyboard";
const TICK: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(5);
/// Shortest time between temperature screen uploads.
const REDRAW: Duration = Duration::from_secs(2);

pub enum Cmd {
    Cooling(Channel, Cooling),
    /// A motherboard fan's setting; `None` gives it back to the BIOS.
    BoardFan(u8, Option<Cooling>),
    Light(String, Light),
    /// How many LEDs a motherboard header has.
    HeaderLeds(u8, u8),
    /// The effects to choose from, after one was added.
    Effects(Library),
    /// Look at the mouse's buttons again, as its own keys or another program may have changed them.
    ReadButtons,
    Buttons(Vec<Change>),
    /// Puts the mouse's buttons back to what they were before the app changed any.
    RestoreButtons,
    /// The same for the keyboard's keys.
    ReadKeys,
    Keys(Vec<keyboard::Change>),
    RestoreKeys,
    /// The lighting the keyboard plays by itself, and whether to save it there.
    Glow(Glow, bool),
    /// Stop playing on a device and leave it to its own lighting.
    Release(&'static str),
    /// Hands the lights back to devices that want that, answers, and ends the thread.
    Quit(Sender<()>),
    /// A device's lights stopped working.
    Dark(&'static str, io::Error),
    Screen(Screen),
    /// What the temperature screen shows.
    Style(Vec<Source>, Rgb),
    Panel(Panel),
    /// A file finished converting; the number says which request it answers.
    Loaded(u64, Result<Media, String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub status: Option<Status>,
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
    pub panel: Option<Panel>,
    /// Motherboard fans, or `None` without a driver for them.
    pub board: Option<Vec<Fan>>,
    pub board_controllable: bool,
    pub board_error: Option<String>,
    pub zones: Vec<Zone>,
    /// Why the motherboard's RGB headers aren't among the zones.
    pub headers_error: Option<String>,
    /// Why the graphics card's lights aren't among the zones.
    pub gpu_error: Option<String>,
    /// Why the headset's lights aren't among the zones.
    pub headset_error: Option<String>,
    /// The mouse's model, and its buttons if they can be set.
    pub mouse: Option<(&'static str, Option<Buttons>)>,
    /// Why the mouse can't be used.
    pub mouse_error: Option<String>,
    /// Why the last change to its buttons failed.
    pub buttons_error: Option<String>,
    pub keyboard: Option<Seen>,
    /// Why the keyboard can't be used.
    pub keyboard_error: Option<String>,
    /// Why the last change to it failed.
    pub keys_error: Option<String>,
    /// What this app last put on the LCD.
    pub preview: Option<Arc<RgbaImage>>,
    /// Set while a file is being converted or uploaded.
    pub busy: bool,
    pub device_error: Option<String>,
    pub screen_error: Option<String>,
}

pub type Publish = Box<dyn Fn(Snapshot) + Send>;

pub fn start(config: Config, effects: Library, publish: Publish) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    let own = tx.clone();
    thread::Builder::new()
        .name("devices".into())
        .spawn(move || Worker::new(config, effects, own, publish).run(&rx))
        .expect("can start a thread");
    tx
}

struct Worker {
    config: Config,
    effects: Library,
    tx: Sender<Cmd>,
    publish: Publish,
    sensors: Sensors,
    kraken: Option<Kraken>,
    /// The lights being driven, by device.
    stages: BTreeMap<&'static str, Stage>,
    retry_at: Instant,
    board: Option<Board>,
    board_retry_at: Instant,
    headers_retry_at: Instant,
    gpu_retry_at: Instant,
    headset_retry_at: Instant,
    mouse: Option<Mouse>,
    mouse_retry_at: Instant,
    /// What was plugged in when the mouse was last looked for.
    nodes: Vec<PathBuf>,
    /// Whether to look for the mouse once more, as what was just plugged in may not answer yet.
    look_again: bool,
    keyboard: Option<Keyboard>,
    keyboard_retry_at: Instant,
    quit: Option<Sender<()>>,
    /// Smoothed temperature the motherboard fans follow.
    heat: Option<f32>,
    snap: Snapshot,
    /// Identifies the newest file conversion; older ones are dropped.
    load: u64,
    live: Live,
}

/// Upload state of the temperature screen: two buckets, so one can fill while the other shows.
#[derive(Default)]
struct Live {
    ready: bool,
    next: u8,
    shown: Option<Vec<String>>,
    at: Option<Instant>,
}

/// Whether the device itself went away, rather than refusing one request.
fn lost(e: &io::Error) -> bool {
    e.raw_os_error().is_some()
        || matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied)
}

impl Worker {
    fn new(config: Config, effects: Library, tx: Sender<Cmd>, publish: Publish) -> Worker {
        Worker {
            config,
            effects,
            tx,
            publish,
            sensors: Sensors::detect(),
            kraken: None,
            stages: BTreeMap::new(),
            retry_at: Instant::now(),
            board: None,
            board_retry_at: Instant::now(),
            headers_retry_at: Instant::now(),
            gpu_retry_at: Instant::now(),
            headset_retry_at: Instant::now(),
            mouse: None,
            mouse_retry_at: Instant::now(),
            nodes: Vec::new(),
            look_again: false,
            keyboard: None,
            keyboard_retry_at: Instant::now(),
            quit: None,
            heat: None,
            snap: Snapshot::default(),
            load: 0,
            live: Live::default(),
        }
    }

    fn run(mut self, rx: &Receiver<Cmd>) {
        let mut tick = Instant::now();
        let mut wall = SystemTime::now();
        loop {
            match rx.recv_timeout(tick.saturating_duration_since(Instant::now())) {
                Ok(first) => {
                    // Dragging a slider queues many settings; only the newest of each matters.
                    self.apply(std::iter::once(first).chain(rx.try_iter()).collect());
                    if let Some(done) = self.quit.take() {
                        std::mem::take(&mut self.stages).into_values().for_each(Stage::quit);
                        let _ = done.send(());
                        return;
                    }
                    self.publish();
                }
                Err(RecvTimeoutError::Timeout) => {
                    // `Instant` stands still during suspend, the wall clock doesn't. Devices
                    // lose their settings while the machine sleeps, so set them up again.
                    let slept = wall.elapsed().is_ok_and(|d| d > Duration::from_secs(20));
                    if slept {
                        self.kraken = None;
                        self.stages.clear();
                        self.headers_retry_at = Instant::now();
                        self.gpu_retry_at = Instant::now();
                        self.headset_retry_at = Instant::now();
                        self.mouse = None;
                        self.mouse_retry_at = Instant::now();
                        self.keyboard = None;
                        self.keyboard_retry_at = Instant::now();
                        self.retry_at = Instant::now();
                    }
                    self.connect();
                    self.connect_headers();
                    self.connect_gpu();
                    self.connect_headset();
                    self.connect_mouse();
                    self.connect_keyboard();
                    self.poll();
                    self.publish();
                    tick = Instant::now() + TICK;
                    wall = SystemTime::now();
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn publish(&self) {
        (self.publish)(self.snap.clone());
    }

    /// Opens whatever isn't open yet and restores its saved settings.
    fn connect(&mut self) {
        if (self.kraken.is_some() && self.stages.contains_key(CONTROLLER)) || Instant::now() < self.retry_at {
            return;
        }
        self.retry_at = Instant::now() + RETRY;
        let mut error = None;
        if self.kraken.is_none() {
            match Kraken::open() {
                Ok(Some(k)) => {
                    self.kraken = Some(k);
                    if let Err(e) = self.setup_kraken() {
                        error = Some(e);
                        self.kraken = None;
                    }
                }
                Ok(None) => error = Some(io::Error::new(io::ErrorKind::NotFound, "No Kraken Elite found")),
                Err(e) => error = Some(e),
            }
        }
        if !self.stages.contains_key(CONTROLLER)
            && let Err(e) = self.setup_controller()
        {
            error = error.or(Some(e));
        }
        self.snap.device_error = error.map(|e| describe(&e));
    }

    fn setup_kraken(&mut self) -> io::Result<()> {
        self.stages.remove(KRAKEN);
        let Some(k) = &mut self.kraken else { return Ok(()) };
        self.snap.panel = Some(k.panel()?);
        let found = k.accessories()?;
        for channel in [Channel::Pump, Channel::Fan] {
            if let Some(cooling) = self.config.cooling(channel) {
                k.set_curve(channel, &cooling.curve(channel))?;
            }
        }
        let layouts = self.set_zones(KRAKEN, found);
        self.show_screen();
        // The screen may have failed, and its lights are set up again with the rest then.
        if let Some(k) = &self.kraken
            && let Some(lights) = k.lights()?
        {
            self.light_up(KRAKEN, lights, layouts);
        }
        Ok(())
    }

    fn setup_controller(&mut self) -> io::Result<()> {
        for pid in CONTROLLER_PIDS {
            if let Some(mut hid) = Hid::open(kraken::VID, pid)? {
                let found = lights::accessories(&mut hid)?;
                let layouts = self.set_zones(CONTROLLER, found);
                if let Some(lights) = Nzxt::open(kraken::VID, pid)? {
                    self.light_up(CONTROLLER, lights, layouts);
                }
                return Ok(());
            }
        }
        Ok(())
    }

    /// Opens the motherboard's RGB headers. They are optional, so trouble with them is shown on the
    /// Lighting page only.
    fn connect_headers(&mut self) {
        if self.stages.contains_key(BOARD) || Instant::now() < self.headers_retry_at {
            return;
        }
        self.headers_retry_at = Instant::now() + RETRY;
        self.snap.zones.retain(|z| !z.id.starts_with(BOARD));
        self.snap.headers_error = None;
        match Mystic::open() {
            Ok(None) => {}
            Ok(Some(headers)) => {
                for (i, (name, label)) in mystic::HEADERS.into_iter().enumerate() {
                    self.snap.zones.push(Zone { id: format!("{BOARD}:{i}"), name: name.into(), detail: label.into() });
                }
                self.sort_zones();
                let layouts = (0..mystic::HEADERS.len() as u8).map(|header| self.header_layout(header)).collect();
                self.light_up(BOARD, headers, layouts);
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                self.snap.headers_error = Some("The motherboard's RGB headers need permission. The README explains how to give it.".into());
            }
            Err(e) => self.snap.headers_error = Some(format!("The motherboard's RGB headers can't be used: {e}")),
        }
    }

    fn header_layout(&self, header: u8) -> Layout {
        Layout { light: header, leds: mystic::strip(self.config.leds_on_header(header)) }
    }

    /// Opens the graphics card's lights, which are as optional as the headers.
    fn connect_gpu(&mut self) {
        if self.stages.contains_key(GPU) || Instant::now() < self.gpu_retry_at {
            return;
        }
        self.gpu_retry_at = Instant::now() + RETRY;
        self.snap.zones.retain(|z| !z.id.starts_with(GPU));
        self.snap.gpu_error = None;
        match Gpu::open() {
            Ok(None) => {}
            Ok(Some(gpu)) => {
                self.snap.zones.push(Zone { id: format!("{GPU}:0"), name: "Graphics card".into(), detail: "Gigabyte RX 9070 XT".into() });
                self.sort_zones();
                self.light_up(GPU, gpu, vec![Layout { light: 0, leds: gpu::LEDS.to_vec() }]);
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound) => {
                self.snap.gpu_error = Some("The graphics card's lights need permission. The README explains how to give it.".into());
            }
            Err(e) => self.snap.gpu_error = Some(format!("The graphics card's lights can't be used: {e}")),
        }
    }

    /// Opens the headset's lights. It may be unplugged at any time, which is no reason to complain.
    fn connect_headset(&mut self) {
        if self.stages.contains_key(HEADSET) || Instant::now() < self.headset_retry_at {
            return;
        }
        self.headset_retry_at = Instant::now() + RETRY;
        self.snap.zones.retain(|z| !z.id.starts_with(HEADSET));
        self.snap.headset_error = None;
        match Headset::open() {
            Ok(None) => {}
            Ok(Some(headset)) => {
                self.snap.zones.push(Zone { id: format!("{HEADSET}:0"), name: "Headset".into(), detail: "Alienware AW520H".into() });
                self.sort_zones();
                self.light_up(HEADSET, headset, vec![Layout { light: 0, leds: headset::LEDS.to_vec() }]);
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                self.snap.headset_error = Some("The headset's lights need permission. The README explains how to give it.".into());
            }
            Err(e) => self.snap.headset_error = Some(format!("The headset's lights can't be used: {e}")),
        }
    }

    /// Opens the mouse. It changes its connection when its cable is plugged in, so it is looked for
    /// again whenever something is plugged in or out.
    fn connect_mouse(&mut self) {
        let nodes = hid::all_nodes();
        let changed = nodes != self.nodes;
        let idle = self.mouse.is_some() && !self.look_again || Instant::now() < self.mouse_retry_at;
        if !changed && idle {
            return;
        }
        self.look_again = changed;
        self.nodes = nodes;
        self.mouse_retry_at = Instant::now() + RETRY;
        let found = Mouse::open(Config::mouse_dir().ok());
        if let Some(old) = &self.mouse
            && old.check().is_ok()
            && found.as_ref().is_ok_and(|new| new.as_ref().is_none_or(|new| new.same(old)))
        {
            return; // Still there, if maybe asleep.
        }
        self.forget_mouse();
        self.snap.mouse_error = None;
        let opened = found.and_then(|mouse| {
            let Some(mut mouse) = mouse else { return Ok(None) };
            let (buttons, lights) = (mouse.buttons()?, mouse.lights()?);
            Ok(Some((mouse, buttons, lights)))
        });
        match opened {
            Ok(None) => {}
            Ok(Some((mouse, buttons, lights))) => {
                self.snap.mouse = Some((mouse.model, buttons));
                if let Some(lights) = lights {
                    self.snap.zones.push(Zone { id: format!("{MOUSE}:0"), name: "Mouse".into(), detail: format!("Logitech {}", mouse.model) });
                    self.sort_zones();
                    let layouts = vec![Layout { light: 0, leds: lights.places() }];
                    self.light_up(MOUSE, lights, layouts);
                }
                self.mouse = Some(mouse);
            }
            Err(e) if asleep(&e) => {}
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                self.snap.mouse_error = Some("The mouse needs permission. The README explains how to give it.".into());
            }
            Err(e) => self.snap.mouse_error = Some(format!("The mouse can't be used: {e}")),
        }
    }

    fn forget_mouse(&mut self) {
        self.mouse = None;
        self.stages.remove(MOUSE);
        self.snap.zones.retain(|z| !z.id.starts_with(MOUSE));
        self.snap.mouse = None;
        self.snap.buttons_error = None;
    }

    fn use_buttons(&mut self, run: impl FnOnce(&mut Mouse) -> io::Result<Option<Buttons>>) {
        let Some(mouse) = &mut self.mouse else { return };
        let result = run(mouse);
        self.snap.buttons_error = match result {
            Ok(buttons) => {
                self.snap.mouse = Some((mouse.model, buttons));
                None
            }
            Err(e) if asleep(&e) => Some("The mouse doesn't answer. Move it to wake it up, then try again.".into()),
            Err(e) => Some(format!("The mouse's buttons can't be used: {e}")),
        };
    }

    /// Opens the keyboard, which is there while it is on its cable.
    fn connect_keyboard(&mut self) {
        if self.keyboard.as_ref().is_some_and(|k| k.check().is_ok()) || Instant::now() < self.keyboard_retry_at {
            return;
        }
        self.keyboard_retry_at = Instant::now() + RETRY;
        self.forget_keyboard();
        self.snap.keyboard_error = None;
        let opened = Keyboard::open(Config::keyboard_dir().ok()).and_then(|keyboard| {
            let Some(mut keyboard) = keyboard else { return Ok(None) };
            let seen = keyboard.look()?;
            Ok(Some((keyboard, seen)))
        });
        match opened {
            Ok(None) if Keyboard::has_receiver() => {
                self.snap.keyboard_error = Some("The Keychron K2 Max can only be set over its cable, not 2.4 GHz. Plug the cable in and slide the switch on its side to Cable.".into());
            }
            Ok(None) => {}
            Ok(Some((keyboard, seen))) => {
                self.snap.keyboard = Some(seen);
                if let Some(lights) = keyboard.lights() {
                    self.snap.zones.push(Zone { id: format!("{KEYBOARD}:0"), name: "Keyboard".into(), detail: keyboard::MODEL.into() });
                    self.sort_zones();
                    self.light_up(KEYBOARD, lights, vec![Layout { light: 0, leds: keyboard::places() }]);
                }
                self.keyboard = Some(keyboard);
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                self.snap.keyboard_error = Some("The keyboard needs permission. The README explains how to give it.".into());
            }
            Err(e) => self.snap.keyboard_error = Some(format!("The keyboard can't be used: {e}")),
        }
    }

    fn forget_keyboard(&mut self) {
        self.keyboard = None;
        self.stages.remove(KEYBOARD);
        self.snap.zones.retain(|z| !z.id.starts_with(KEYBOARD));
        self.snap.keyboard = None;
        self.snap.keys_error = None;
    }

    fn use_keyboard(&mut self, run: impl FnOnce(&mut Keyboard) -> io::Result<Seen>) {
        let Some(keyboard) = &mut self.keyboard else { return };
        self.snap.keys_error = match run(keyboard) {
            Ok(seen) => {
                self.snap.keyboard = Some(seen);
                None
            }
            Err(e) => Some(format!("The keyboard can't be set: {e}")),
        };
    }

    /// Ends the app's effect on a device, which goes back to its own lighting if it has any.
    fn release(&mut self, device: &'static str) {
        self.config.lights.retain(|id, _| !id.starts_with(device));
        if let Some(stage) = self.stages.remove(device) {
            stage.quit();
        }
        // So that an effect picked later has something to play on.
        if device == KEYBOARD {
            if let Some(lights) = self.keyboard.as_ref().and_then(Keyboard::lights) {
                self.light_up(KEYBOARD, lights, vec![Layout { light: 0, leds: keyboard::places() }]);
            }
            self.use_keyboard(Keyboard::look);
        }
    }

    /// Hands a device's lights to a thread of their own and restores what they were showing.
    fn light_up(&mut self, device: &'static str, driver: impl Driver, layouts: Vec<Layout>) {
        let tx = self.tx.clone();
        let stage = Stage::start(driver, layouts, move |e| drop(tx.send(Cmd::Dark(device, e))));
        self.stages.insert(device, stage);
        for (id, light) in self.config.lights.iter().filter(|(id, _)| id.starts_with(device)) {
            self.play(id, light);
        }
    }

    /// Does nothing while the device is unplugged; the setting is applied when it comes back.
    fn play(&self, id: &str, light: &Light) {
        let Some((device, channel)) = id.split_once(':') else { return };
        // An added effect whose file is gone leaves the light alone. The Lighting page says so.
        let (Some(stage), Ok(channel), Some(effect)) =
            (self.stages.get(device), channel.parse(), self.effects.get(&light.effect))
        else {
            return;
        };
        if let Ok(show) = Show::new(effect, light) {
            stage.play(channel, show);
        }
    }

    /// A device stopped taking colors. It is opened again after a while.
    fn lights_failed(&mut self, device: &str, e: &io::Error) {
        self.stages.remove(device);
        match device {
            BOARD => self.snap.headers_error = Some(format!("The motherboard refused a light setting: {e}")),
            // Unplugged, most likely. Opening it again tells.
            HEADSET => self.snap.zones.retain(|z| !z.id.starts_with(HEADSET)),
            MOUSE => {
                self.forget_mouse();
                self.mouse_retry_at = Instant::now() + RETRY;
            }
            KEYBOARD => {
                self.forget_keyboard();
                self.keyboard_retry_at = Instant::now() + RETRY;
            }
            GPU => self.snap.gpu_error = Some(format!("The graphics card refused a light setting: {e}")),
            _ => {
                self.snap.device_error = Some(describe(e));
                if device == KRAKEN {
                    self.kraken = None;
                }
            }
        }
    }

    /// Lists what is connected to an NZXT device and returns where its LEDs are.
    fn set_zones(&mut self, device: &str, found: Vec<Option<Accessory>>) -> Vec<Layout> {
        let mut layouts = Vec::new();
        self.snap.zones.retain(|z| !z.id.starts_with(device));
        for (i, accessory) in found.into_iter().enumerate() {
            let Some(Accessory { name: detail, leds }) = accessory else { continue };
            layouts.push(Layout { light: i as u8, leds });
            let name = match (device, detail.as_str()) {
                (KRAKEN, "Pump ring") => "Pump ring".into(),
                (KRAKEN, _) => "Radiator fans".into(),
                _ => format!("Fan group {}", i + 1),
            };
            let detail = if detail == name { "Kraken Elite".into() } else { detail };
            self.snap.zones.push(Zone { id: format!("{device}:{i}"), name, detail });
        }
        self.sort_zones();
        layouts
    }

    /// The cooler first, then the rest of the case, and what is on the desk last.
    fn sort_zones(&mut self) {
        let rank = |id: &str| [KRAKEN, CONTROLLER, GPU, BOARD, HEADSET, MOUSE, KEYBOARD].iter().position(|d| id.starts_with(d));
        self.snap.zones.sort_by_key(|z| (rank(&z.id), z.id.clone()));
    }

    fn apply(&mut self, cmds: Vec<Cmd>) {
        let (mut pump, mut fan, mut panel, mut screen) = (None, None, None, false);
        let mut lit = BTreeMap::new();
        let mut counted = BTreeMap::new();
        let mut board = false;
        let mut glow: Option<(Glow, bool)> = None;
        for cmd in cmds {
            match cmd {
                Cmd::Cooling(Channel::Pump, c) => pump = Some(c),
                Cmd::Cooling(Channel::Fan, c) => fan = Some(c),
                Cmd::BoardFan(id, cooling) => {
                    match cooling {
                        Some(cooling) => drop(self.config.board.insert(id, cooling)),
                        None => drop(self.config.board.remove(&id)),
                    }
                    board = true;
                }
                Cmd::Light(id, light) => drop(lit.insert(id, light)),
                Cmd::HeaderLeds(header, count) => drop(counted.insert(header, count)),
                Cmd::Effects(effects) => self.effects = effects,
                Cmd::ReadButtons => self.use_buttons(Mouse::buttons),
                Cmd::Buttons(changes) => self.use_buttons(|mouse| mouse.assign(&changes)),
                Cmd::RestoreButtons => self.use_buttons(Mouse::restore),
                Cmd::ReadKeys => self.use_keyboard(Keyboard::look),
                Cmd::Keys(changes) => self.use_keyboard(|keyboard| keyboard.assign(&changes)),
                Cmd::RestoreKeys => self.use_keyboard(Keyboard::restore),
                Cmd::Glow(new, save) => glow = Some((new, save || glow.is_some_and(|g| g.1))),
                Cmd::Release(device) => {
                    lit.retain(|id: &String, _| !id.starts_with(device));
                    self.release(device);
                }
                Cmd::Quit(done) => self.quit = Some(done),
                Cmd::Dark(device, e) => self.lights_failed(device, &e),
                Cmd::Panel(p) => panel = Some(p),
                Cmd::Style(sources, accent) => {
                    self.config.sources = sources;
                    self.config.accent = accent;
                    self.live.shown = None;
                    self.live.at = None;
                }
                Cmd::Screen(s) => {
                    self.config.screen = Some(s);
                    screen = true;
                }
                Cmd::Loaded(id, media) if id == self.load => self.finish_load(media),
                Cmd::Loaded(..) => {}
            }
        }

        for (channel, cooling) in [(Channel::Pump, pump), (Channel::Fan, fan)] {
            let Some(cooling) = cooling else { continue };
            let curve = cooling.curve(channel);
            match channel {
                Channel::Pump => self.config.pump = Some(cooling),
                Channel::Fan => self.config.fan = Some(cooling),
            }
            let sent = self.kraken.as_mut().map_or(Ok(()), |k| k.set_curve(channel, &curve));
            self.check_kraken(sent);
        }
        if board {
            self.drive_board();
        }
        if let Some((glow, save)) = glow {
            self.use_keyboard(|keyboard| {
                keyboard.set_glow(glow, save)?;
                keyboard.look()
            });
        }
        for (header, count) in counted {
            self.config.header_leds.insert(header, count);
            if let Some(stage) = self.stages.get(BOARD) {
                stage.arrange(self.header_layout(header));
            }
        }
        for (id, light) in lit {
            self.play(&id, &light);
            self.config.lights.insert(id, light);
        }
        if let Some(panel) = panel {
            let turned = self.snap.panel.is_some_and(|p| p.rotation != panel.rotation);
            let sent = self.kraken.as_mut().map_or(Ok(()), |k| k.set_panel(panel));
            self.snap.panel = Some(panel);
            self.check_kraken(sent);
            // Uploads have to be turned by us, so send the picture again.
            screen |= turned;
        }
        if screen {
            self.show_screen();
        }
    }

    fn check_kraken(&mut self, result: io::Result<()>) {
        if let Err(e) = result {
            self.snap.device_error = Some(describe(&e));
            if lost(&e) {
                self.kraken = None;
            }
        }
    }

    /// Starts showing the configured screen from scratch.
    fn show_screen(&mut self) {
        self.load += 1; // Whatever is still converting is out of date.
        self.live = Live::default();
        self.snap.busy = false;
        self.snap.screen_error = None;
        match self.config.screen.clone() {
            None => {}
            Some(Screen::BuiltIn) => {
                self.snap.preview = None;
                let shown = self.kraken.as_mut().map_or(Ok(()), Kraken::show_coolant);
                self.check_screen(shown);
            }
            Some(Screen::Temperatures) => self.draw_live(),
            Some(Screen::Media(path)) => self.load_media(path),
        }
    }

    fn load_media(&mut self, path: PathBuf) {
        self.snap.busy = true;
        let (id, tx, turns) = (self.load, self.tx.clone(), self.rotation());
        thread::spawn(move || {
            let media = std::panic::catch_unwind(|| lcd::load(&path, turns))
                .unwrap_or_else(|_| Err("that file could not be converted".into()));
            let _ = tx.send(Cmd::Loaded(id, media));
        });
    }

    fn finish_load(&mut self, media: Result<Media, String>) {
        self.snap.busy = false;
        let media = match media {
            Ok(media) => media,
            Err(e) => {
                self.snap.screen_error = Some(e);
                return;
            }
        };
        let turns = self.rotation();
        let Some(k) = &mut self.kraken else { return };
        let shown = k.clear_assets().and_then(|()| match &media {
            Media::Still(img) => k.show_asset(Asset::Rgba, &lcd::raw(&lcd::rotate(img.clone(), turns)), 0, 0),
            Media::Animation { gif, .. } => k.show_asset(Asset::Gif, gif, 0, 0),
        });
        if shown.is_ok() {
            self.snap.preview = Some(Arc::new(media.preview().clone()));
        }
        self.check_screen(shown);
    }

    fn check_screen(&mut self, result: io::Result<()>) {
        if let Err(e) = result {
            self.snap.screen_error = Some(describe(&e));
            if lost(&e) {
                self.kraken = None;
            }
        }
    }

    fn rotation(&self) -> u8 {
        self.snap.panel.map_or(0, |p| p.rotation)
    }

    fn poll(&mut self) {
        self.snap.cpu = self.sensors.cpu();
        self.snap.gpu = self.sensors.gpu();
        let now = [self.snap.cpu, self.snap.gpu].into_iter().flatten().reduce(f32::max);
        // Chips jump by 10 °C in a second under a short load; the fans needn't.
        self.heat = now.map(|now| self.heat.map_or(now, |heat| heat + (now - heat) * 0.2));
        self.drive_board();
        let status = self.kraken.as_mut().map(Kraken::status).transpose();
        match status {
            Ok(status) => {
                if status.is_some() && self.stages.contains_key(CONTROLLER) {
                    self.snap.device_error = None;
                }
                self.snap.status = status;
            }
            Err(e) => {
                self.snap.status = None;
                self.check_kraken(Err(e));
            }
        }
        if self.config.screen == Some(Screen::Temperatures) {
            self.draw_live();
        }
    }

    /// Moves the motherboard fans to where the current temperature wants them.
    fn drive_board(&mut self) {
        if self.board.as_ref().is_some_and(|b| !b.present()) {
            self.board = None;
        }
        if self.board.is_none() && Instant::now() >= self.board_retry_at {
            self.board_retry_at = Instant::now() + RETRY;
            self.board = Board::detect();
        }
        let wanted = &self.config.board;
        let Some(board) = &mut self.board else {
            self.snap.board = None;
            self.snap.board_controllable = false;
            self.snap.board_error = None;
            return;
        };
        let fans = board.fans(|id| wanted.contains_key(&id));
        self.snap.board_controllable = board.controllable();
        self.snap.board_error = None;
        if self.snap.board_controllable {
            let mut result = board.keep_alive();
            for fan in &fans {
                let next = match (wanted.get(&fan.id), self.heat) {
                    (Some(c), Some(heat)) => board.hold(fan.id, c.board_duty(heat).max(fan.min()), if c.profile == Profile::Fixed { 1 } else { 2 }),
                    // Not ours, or no temperature to go by: the BIOS knows better.
                    _ => board.release(fan.id),
                };
                result = result.and(next);
            }
            self.snap.board_error = result.err().map(|e| format!("The motherboard refused a fan setting: {e}"));
        }
        self.snap.board = Some(fans);
    }

    /// Redraws the temperature screen when a displayed value changed.
    fn draw_live(&mut self) {
        if self.kraken.is_none() || self.live.at.is_some_and(|at| at.elapsed() < REDRAW) {
            return;
        }
        let readings: Vec<Reading> = self
            .config
            .sources
            .iter()
            .map(|source| Reading {
                label: source.name(),
                celsius: match source {
                    Source::Cpu => self.snap.cpu,
                    Source::Gpu => self.snap.gpu,
                    Source::Coolant => self.snap.status.map(|s| s.coolant),
                },
            })
            .collect();
        let values: Vec<String> = readings.iter().map(lcd::degrees).collect();
        if self.live.shown.as_ref() == Some(&values) {
            return;
        }
        let img = lcd::temperatures(&readings, self.config.accent);
        let shown = self.upload_live(&img);
        self.live.at = Some(Instant::now());
        if shown.is_ok() {
            self.live.shown = Some(values);
            self.snap.screen_error = None;
            self.snap.preview = Some(Arc::new(img));
        } else {
            self.live.ready = false;
        }
        self.check_screen(shown);
    }

    fn upload_live(&mut self, img: &RgbaImage) -> io::Result<()> {
        let turns = self.rotation();
        let Some(k) = &mut self.kraken else { return Ok(()) };
        if !self.live.ready {
            k.clear_assets()?;
            self.live.ready = true;
        }
        let data = lcd::raw(&lcd::rotate(img.clone(), turns));
        let start = usize::from(self.live.next) * kraken::asset_kib(data.len());
        k.show_asset(Asset::Rgba, &data, self.live.next, start as u16)?;
        self.live.next ^= 1;
        Ok(())
    }
}

fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            format!("No permission to use the device ({e}). Install liquidctl's udev rules and replug it.")
        }
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::board::tests::Fake;

    /// Goes through everything the app does with the keyboard, without opening any other device.
    #[test]
    #[ignore = "changes real hardware"]
    fn live_keyboard_worker() {
        let light = |effect: &str| Light { effect: format!("org.conjurergb.{effect}"), values: Default::default(), speed: 2 };
        let mut config = Config::default();
        config.lights.insert("keyboard:0".into(), light("rainbow"));
        let (tx, rx) = mpsc::channel();
        let mut w = Worker::new(config, Library::built_in(), tx, Box::new(|_| {}));
        let seen = |w: &mut Worker, cmd| {
            w.apply(vec![cmd]);
            thread::sleep(Duration::from_secs(2));
            w.apply(vec![Cmd::ReadKeys]);
            assert_eq!((&w.snap.keyboard_error, &w.snap.keys_error), (&None, &None));
            w.snap.keyboard.clone().expect("a K2 Max on its cable")
        };
        w.connect_keyboard();
        assert_eq!(w.snap.zones.iter().map(|z| z.id.as_str()).collect::<Vec<_>>(), ["keyboard:0"]);
        let first = seen(&mut w, Cmd::ReadKeys);
        assert!(first.playing && first.each_key);

        let other = Glow { effect: 1, color: [85, 255], ..first.glow };
        let now = seen(&mut w, Cmd::Glow(other, true));
        assert!(now.playing && now.glow == other, "{now:?}");
        let now = seen(&mut w, Cmd::Release(KEYBOARD));
        assert!(!now.playing && now.glow == other && w.config.lights.is_empty(), "{now:?}");
        let now = seen(&mut w, Cmd::Light("keyboard:0".into(), light("comet")));
        assert!(now.playing && now.glow == other);
        seen(&mut w, Cmd::Glow(first.glow, true));
        std::mem::take(&mut w.stages).into_values().for_each(Stage::quit);
        let now = seen(&mut w, Cmd::ReadKeys);
        assert_eq!(now, Seen { playing: false, ..first });
        assert!(rx.try_recv().is_err(), "the lights never failed");
    }

    #[test]
    fn motherboard_fans_follow_the_heat_until_given_back() {
        let fake = Fake::new("worker");
        let mut w = Worker::new(Config::default(), Library::built_in(), mpsc::channel().0, Box::new(|_| {}));
        w.board = Some(fake.board());
        w.heat = Some(60.0);
        w.drive_board();
        assert_eq!((fake.get("pwm3"), fake.get("pwm3_enable")), ("128".into(), "2".into()), "left alone until asked");
        assert_eq!(w.snap.board.as_ref().map(Vec::len), Some(1));

        let set = |w: &mut Worker, id, c| w.apply(vec![Cmd::BoardFan(id, c)]);
        set(&mut w, 3, Some(Cooling::new(Channel::Fan)));
        assert_eq!(fake.get("pwm3"), "102", "40% at 60 °C");
        fake.set("pwm3_enable", "1"); // The driver does this on a write to pwm3.
        w.heat = Some(96.0);
        w.drive_board();
        assert_eq!(fake.get("pwm3"), "255");

        let stopped = Cooling { profile: Profile::Fixed, fixed: 0, ..Cooling::new(Channel::Fan) };
        w.heat = Some(50.0);
        set(&mut w, 2, Some(stopped));
        assert_eq!(fake.get("pwm2"), "102", "a pump header never drops below 40%");
        fake.set("pwm2_enable", "1");

        w.heat = None;
        w.drive_board();
        assert_eq!((fake.get("pwm3_enable"), fake.get("pwm2_enable")), ("2".into(), "2".into()), "no temperature, so the BIOS decides");
        assert_eq!(fake.get("fan_control_watchdog"), "0");

        w.heat = Some(50.0);
        w.drive_board();
        fake.set("pwm3_enable", "1");
        set(&mut w, 3, None);
        assert_eq!(fake.get("pwm3_enable"), "2");
        assert!(w.snap.board_error.is_none());
    }
}
