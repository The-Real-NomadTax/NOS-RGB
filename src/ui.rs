//! The window: live readings on top, then cooling, lighting and display settings.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;

use rexf::{Parameter, ParameterKind, Value};
use rune::{Color, Cursor, Cx, El, FileDialogOptions, Pixels, ScrollSpec, Tx, col, el, hex, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ColorPicker, Hsv, Kit, LineChart, PaletteSeed, SegmentedControl,
    Select, SelectAppearance, Slider, Switch,
};

use crate::autostart;
use crate::config::{BOARD_FULL, BOARD_POINTS, Config, Cooling, POINTS, Profile, Screen, Source};
use crate::effects::{self, Library, Light, Rgb, Show};
use crate::hw::board::Fan;
use crate::hw::keyboard::{self, Code, GLOWS, Glow};
use crate::hw::kraken::{Channel, Panel};
use crate::hw::mouse::{self, Action, Buttons, LEFT_CLICK};
use crate::hw::mystic::MAX_LEDS;
use crate::worker::{Cmd, Snapshot};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Cooling,
    Lighting,
    Mouse,
    Keyboard,
    Display,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Cooling, "Cooling"), (Tab::Lighting, "Lighting"), (Tab::Mouse, "Mouse"), (Tab::Keyboard, "Keyboard"), (Tab::Display, "Display"),
];
const STARTUP: &str = "Open in tray on startup";
const SPEEDS: [&str; 5] = ["Slowest", "Slow", "Normal", "Fast", "Fastest"];
/// Colors shown on a line.
const SWATCHES: usize = 12;
/// The key of the list of effects, for `State::open`.
pub const EFFECT: &str = "effect";
/// The same for what a mouse button or key does.
pub const ACTION: &str = "action";
const KINDS: [&str; 5] = ["Mouse", "Key", "Media", "DPI and more", "Off"];
/// The same for keys. The first is only there with Fn held.
const KEY_KINDS: [&str; 6] = ["Same", "Key", "Media", "Mouse", "Special", "Off"];
/// The widest a key gets in the keyboard's picture, with the gap next to it.
const WIDEST_KEY: f32 = 72.0;
/// What is next to the picture in the window.
const AROUND_KEYS: f32 = 86.0;
/// The card next to the one for a key.
const GLOW_CARD: f32 = 372.0;
const KEY_GAP: f32 = 5.0;
const PICTURES: [&str; 6] = ["gif", "png", "jpg", "jpeg", "webp", "bmp"];
const PALETTE: [&str; 9] =
    ["#ff0000", "#ff6a00", "#ffd000", "#00ff40", "#00d5ff", "#0050ff", "#7c3aed", "#ff00a0", "#ffffff"];

pub struct State {
    pub config: Config,
    pub effects: Library,
    /// False when the saved settings couldn't be read, so they are never overwritten.
    pub can_save: bool,
    pub worker: Option<Sender<Cmd>>,
    pub snap: Snapshot,
    pub tab: Tab,
    /// The lighting zone being edited; `None` edits all of them together.
    zone: Option<String>,
    /// The color being edited: which of the effect's settings holds it, and its place in there.
    color: (usize, usize),
    /// The mouse button being edited, and whether that is for when G-Shift is held.
    button: usize,
    shifted: bool,
    /// The key being edited, and whether that is for when Fn is held.
    key: usize,
    with_fn: bool,
    /// The side of the keyboard's switch being edited, if not the one it is on.
    windows: Option<bool>,
    /// The color of the keyboard's own lighting, for its picker.
    glow: Hsv,
    /// The kind of action picked for a button or key, until one of that kind is.
    kind: Option<usize>,
    /// The key of the list that is open.
    pub open: Option<String>,
    /// The picker's own color, which keeps its hue through grays and black.
    picked: Hsv,
    accent: Hsv,
    preview: Option<Pixels>,
    pub autostart: bool,
    pub notice: Option<String>,
}

fn hsv(rgb: Rgb) -> Hsv {
    Hsv::from_srgb8(rgb)
}

impl State {
    pub fn new(config: Config, effects: Library) -> State {
        let mut state = State {
            accent: hsv(config.accent),
            config,
            effects,
            can_save: true,
            worker: None,
            snap: Snapshot::default(),
            tab: Tab::Cooling,
            zone: None,
            color: (0, 0),
            button: 0,
            shifted: false,
            key: 0,
            with_fn: false,
            windows: None,
            glow: Hsv::default(),
            kind: None,
            open: None,
            picked: Hsv::default(),
            preview: None,
            autostart: false,
            notice: None,
        };
        state.sync_picker();
        state
    }

    pub fn receive(&mut self, snap: Snapshot) {
        let same = match (&self.snap.preview, &snap.preview) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.preview =
                snap.preview.as_ref().map(|img| Pixels::from_rgba(img.width(), img.height(), img.as_raw().clone()));
        }
        // While its page is open, the picker may be ahead of the keyboard.
        if let Some(seen) = &snap.keyboard
            && (self.snap.keyboard.is_none() || self.tab != Tab::Keyboard)
        {
            self.glow = hsv(seen.glow.rgb());
        }
        let first = self.snap.zones.is_empty() && !snap.zones.is_empty();
        self.snap = snap;
        if first {
            self.sync_picker();
        }
    }

    fn send(&self, cmd: Cmd) {
        if let Some(worker) = &self.worker {
            let _ = worker.send(cmd);
        }
    }

    fn save(&mut self) {
        if self.can_save && self.worker.is_some()
            && let Err(e) = self.config.save()
        {
            self.notice = Some(format!("Settings could not be saved: {e}"));
        }
    }

    fn edit_cooling(&mut self, channel: Channel, done: bool, edit: impl FnOnce(&mut Cooling)) {
        let slot = match channel {
            Channel::Pump => &mut self.config.pump,
            Channel::Fan => &mut self.config.fan,
        };
        let cooling = slot.get_or_insert_with(|| Cooling::new(channel));
        edit(cooling);
        let cooling = cooling.clone();
        self.send(Cmd::Cooling(channel, cooling));
        if done {
            self.save();
        }
    }

    fn edit_board(&mut self, id: u8, done: bool, edit: impl FnOnce(&mut Cooling)) {
        let cooling = self.config.board.entry(id).or_insert_with(|| Cooling::new(Channel::Fan));
        edit(cooling);
        let cooling = cooling.clone();
        self.send(Cmd::BoardFan(id, Some(cooling)));
        if done {
            self.save();
        }
    }

    fn release_board(&mut self, id: u8) {
        self.config.board.remove(&id);
        self.send(Cmd::BoardFan(id, None));
        self.save();
    }

    /// Zones the lighting page is editing.
    fn targets(&self) -> Vec<String> {
        match &self.zone {
            Some(id) => vec![id.clone()],
            None => self.snap.zones.iter().map(|z| z.id.clone()).collect(),
        }
    }

    /// The motherboard header being edited, if it is just one.
    fn header(&self) -> Option<u8> {
        self.zone.as_ref()?.strip_prefix("board:")?.parse().ok()
    }

    fn set_header_leds(&mut self, header: u8, count: u8, done: bool) {
        self.config.header_leds.insert(header, count);
        self.send(Cmd::HeaderLeds(header, count));
        if done {
            self.save();
        }
    }

    fn light(&self) -> Light {
        self.targets().iter().find_map(|id| self.config.lights.get(id)).cloned().unwrap_or_default()
    }

    fn edit_light(&mut self, done: bool, edit: impl FnOnce(&mut Light)) {
        let mut light = self.light();
        edit(&mut light);
        for id in self.targets() {
            self.send(Cmd::Light(id.clone(), light.clone()));
            self.config.lights.insert(id, light.clone());
        }
        if done {
            self.save();
        }
    }

    /// Every color of the current effect: which setting holds it, its place in there, and the color.
    fn slots(&self) -> Vec<(usize, usize, Rgb)> {
        let light = self.light();
        let Some(effect) = self.effects.get(&light.effect) else { return Vec::new() };
        let parameters = effect.document.parameters.iter().enumerate();
        parameters.flat_map(|(p, parameter)| light.colors(parameter).into_iter().enumerate().map(move |(i, rgb)| (p, i, rgb))).collect()
    }

    /// Points the picker at the chosen color, or the first one if that is gone.
    pub fn sync_picker(&mut self) {
        let slots = self.slots();
        if let Some((p, i, rgb)) = slots.iter().find(|(p, i, _)| (*p, *i) == self.color).or(slots.first()) {
            self.color = (*p, *i);
            self.picked = hsv(*rgb);
        }
    }

    /// Changes the light by way of one of its effect's settings.
    fn edit_setting(&mut self, p: usize, done: bool, edit: impl FnOnce(&mut Light, &Parameter)) {
        let effects = self.effects.clone();
        if let Some(parameter) = effects.get(&self.light().effect).and_then(|e| e.document.parameters.get(p)) {
            self.edit_light(done, |light| edit(light, parameter));
        }
    }

    fn pick_color(&mut self, color: Hsv, done: bool) {
        self.picked = color;
        let (p, i) = self.color;
        self.edit_setting(p, done, |light, parameter| light.set_color(parameter, i, color.to_srgb8()));
    }

    fn add_color(&mut self, p: usize) {
        let copy = self.picked.to_srgb8();
        self.edit_setting(p, true, |light, parameter| light.add_color(parameter, copy));
        let last = self.slots().iter().filter(|slot| slot.0 == p).count().saturating_sub(1);
        self.color = (p, last);
        self.sync_picker();
    }

    fn remove_color(&mut self, p: usize) {
        let i = self.color.1;
        self.edit_setting(p, true, |light, parameter| light.remove_color(parameter, i));
        self.color.1 = i.saturating_sub(1);
        self.sync_picker();
    }

    /// Copies an effect file to the app's own folder and shows it.
    fn add_effect(&mut self, path: &Path) {
        let added = Config::effects_dir().map_err(|e| e.to_string()).and_then(|dir| self.effects.import(&dir, path));
        match added {
            Ok(id) => {
                self.notice = None;
                self.send(Cmd::Effects(self.effects.clone()));
                self.edit_light(true, |light| light.pick(&id));
                self.color = (0, 0);
                self.sync_picker();
            }
            Err(e) => self.notice = Some(format!("That effect can't be used: {e}")),
        }
    }

    /// Makes the chosen mouse button do something else.
    fn assign(&mut self, action: Action) {
        self.kind = None;
        let (button, shifted) = (self.button, self.shifted);
        if let Some((_, Some(buttons))) = &mut self.snap.mouse
            && let Some((_, actions)) = buttons.buttons.get_mut(button)
        {
            actions[usize::from(shifted)] = action; // Until the mouse confirms it.
            self.send(Cmd::Buttons(vec![(shifted, button, action)]));
        }
    }

    /// The layer of keys being edited.
    fn layer(&self) -> usize {
        let on_windows = self.snap.keyboard.as_ref().is_none_or(|k| k.windows);
        keyboard::layer(self.windows.unwrap_or(on_windows), self.with_fn)
    }

    /// Makes the chosen key do something else.
    fn assign_key(&mut self, code: Code) {
        self.kind = None;
        let (layer, key) = (self.layer(), self.key);
        if let Some(old) = self.snap.keyboard.as_mut().and_then(|k| k.codes.get_mut(layer)?.get_mut(key)) {
            *old = code; // Until the keyboard confirms it.
            self.send(Cmd::Keys(vec![(layer, key, code)]));
        }
    }

    fn edit_glow(&mut self, done: bool, edit: impl FnOnce(&mut Glow)) {
        if let Some(seen) = &mut self.snap.keyboard {
            edit(&mut seen.glow);
            let glow = seen.glow;
            self.send(Cmd::Glow(glow, done));
        }
    }

    /// Stops the app's effect on the keyboard, so that its own lighting shows.
    fn release_keyboard(&mut self) {
        self.config.lights.retain(|id, _| !id.starts_with("keyboard"));
        self.send(Cmd::Release("keyboard"));
        self.save();
        self.sync_picker();
    }

    fn set_screen(&mut self, screen: Screen) {
        self.config.screen = Some(screen.clone());
        self.send(Cmd::Screen(screen));
        self.save();
    }

    fn set_media(&mut self, files: &[PathBuf]) {
        match files.iter().find(|p| is_picture(p)) {
            Some(path) => {
                self.notice = None;
                self.set_screen(Screen::Media(path.clone()));
            }
            None => self.notice = Some("That isn't an image the display can show. Use a GIF, PNG, JPEG, WebP or BMP.".into()),
        }
    }

    fn send_style(&mut self, done: bool) {
        self.send(Cmd::Style(self.config.sources.clone(), self.config.accent));
        if done {
            self.save();
        }
    }

    fn edit_panel(&mut self, edit: impl FnOnce(&mut Panel)) {
        if let Some(panel) = &mut self.snap.panel {
            edit(panel);
            let panel = *panel;
            self.send(Cmd::Panel(panel));
        }
    }
}

fn choose_media(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Choose an image or GIF".into(), ..Default::default() }.filter("Images", &PICTURES);
    tx.open_file(options, |s: &mut State, answer, _| match answer {
        Ok(Some(path)) => s.set_media(&[path]),
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("The file chooser could not open: {e}. You can drop a file here instead.")),
    });
}

fn choose_effect(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Add a lighting effect".into(), ..Default::default() }.filter("REXF effects", &[rexf::EXTENSION]);
    tx.open_file(options, |s: &mut State, answer, _| match answer {
        Ok(Some(path)) => s.add_effect(&path),
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("The file chooser could not open: {e}. You can drop a file here instead.")),
    });
}

pub fn kit() -> Kit {
    let c = |s| hex(s).expect("valid color");
    Kit::from_palette(PaletteSeed { bg: c("#0d0d12"), fg: c("#f2f2f7"), accent: c("#8b5cf6") })
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = kit();
    let mut layer = Vec::new();

    let page = match s.tab {
        Tab::Cooling => cooling_page(s, &k),
        Tab::Lighting => lighting_page(s, &k, &mut layer),
        Tab::Mouse => mouse_page(s, &k, &mut layer),
        Tab::Keyboard => keyboard_page(s, &k, &mut layer, cx.window_width()),
        Tab::Display => display_page(s, &k),
    };
    let nav = SegmentedControl::new(&TABS.map(|t| t.1), TABS.iter().position(|t| t.0 == s.tab))
        .key("tabs")
        .label("Section")
        .as_tabs()
        .fit()
        .on_pick(|s: &mut State, i, _| {
            s.tab = TABS[i].0;
            s.open = None;
            s.kind = None;
            match s.tab {
                Tab::Mouse => s.send(Cmd::ReadButtons),
                Tab::Keyboard => s.send(Cmd::ReadKeys),
                _ => {}
            }
        })
        .build(&k);

    let mut body = col().key("content").w_full().px(24.0).pb(24.0).pt(20.0).gap(16.0).child(readings(s, &k));
    for (key, problem) in [("device", &s.snap.device_error), ("notice", &s.notice)] {
        if let Some(problem) = problem {
            body = body.child(Callout::warning().description(problem.as_str()).build(&k).key(key));
        }
    }
    let autostart = Switch::new(s.autostart)
        .key("autostart")
        .label(STARTUP)
        .hide_label()
        .on_toggle(|s: &mut State| match autostart::set(!s.autostart) {
            Ok(on) => s.autostart = on,
            Err(e) => s.notice = Some(e),
        })
        .build(&k);
    let autostart = row().gap(10.0).items_center().child(text(STARTUP).font(k.ty.ui_medium).color(k.c.text_base)).child(autostart);
    body = body.child(row().w_full().items_center().justify_between().child(nav).child(autostart)).child(page);

    let root = col().key("root").w_full().h_full().fill(k.c.page).child(
        col().key("scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(body),
    );
    rune_kit::root(root, layer)
}

fn card(key: &str, k: &Kit) -> El {
    col().key(key.to_owned()).padding(18.0).gap(16.0).radius(14.0).fill(k.c.layer_01).border(1.0, k.c.border_muted)
}

fn heading(title: &str, k: &Kit) -> El {
    text(title).font(k.ty.body_medium).color(k.c.text_base)
}

fn note(copy: impl Into<String>, k: &Kit) -> El {
    text(copy.into()).font(k.ty.ui).color(k.c.text_muted).wrap()
}

/// A label on the left and its control on the right.
fn setting(label: &str, control: El, k: &Kit) -> El {
    row().w_full().min_h(28.0).gap(16.0).items_center()
        .child(text(label.to_owned()).font(k.ty.ui).color(k.c.text_muted).w(92.0).wrap())
        .child(control)
}

fn readings(s: &State, k: &Kit) -> El {
    let degrees = |c: Option<f32>, digits: usize| c.map_or_else(|| "–".into(), |c| format!("{c:.digits$} °C"));
    let status = s.snap.status;
    let rpm = |f: fn(crate::hw::kraken::Status) -> (u16, u8)| {
        status.map_or_else(|| ("–".into(), String::new()), |st| { let (rpm, duty) = f(st); (format!("{rpm} rpm"), format!("{duty}%")) })
    };
    let (pump, pump_duty) = rpm(|st| (st.pump_rpm, st.pump_duty));
    let (fan, fan_duty) = rpm(|st| (st.fan_rpm, st.fan_duty));
    let tiles = [
        ("CPU", degrees(s.snap.cpu, 0), String::new()),
        ("GPU", degrees(s.snap.gpu, 0), String::new()),
        ("Coolant", degrees(status.map(|st| st.coolant), 1), String::new()),
        ("Pump", pump, pump_duty),
        ("Fans", fan, fan_duty),
    ];
    let mut strip = row().key("readings").w_full().gap(12.0);
    for (label, value, extra) in tiles {
        strip = strip.child(
            col().key(format!("reading-{label}")).grow(1.0).px(16.0).py(12.0).gap(4.0).radius(12.0).fill(k.c.layer_01)
                .border(1.0, k.c.border_muted)
                .child(
                    row().w_full().justify_between()
                        .child(text(label).font(k.ty.small_medium).color(k.c.text_muted))
                        .child(text(extra).font(k.ty.small).color(k.c.text_faint)),
                )
                .child(text(value).font(rune::TextStyle { size: 19.0, line_height: 26.0, ..k.ty.body_medium }).color(k.c.text_base)),
        );
    }
    strip
}

fn cooling_page(s: &State, k: &Kit) -> El {
    let cooler = row().w_full().gap(16.0)
        .child(cooling_card(s, k, Channel::Pump, "Pump", "pump"))
        .child(cooling_card(s, k, Channel::Fan, "Radiator fans", "fan"));
    col().key("cooling").w_full().gap(16.0).child(cooler).child(board_card(s, k))
}

fn board_card(s: &State, k: &Kit) -> El {
    let mut out = card("board", k).w_full().child(heading("Motherboard fans", k));
    let Some(fans) = &s.snap.board else {
        return out.child(note("These need a fan driver, and none is loaded on this kernel. The README explains how to set it up.", k));
    };
    if let Some(problem) = &s.snap.board_error {
        out = out.child(Callout::danger().description(problem.as_str()).build(k).key("board-error"));
    }
    if fans.is_empty() {
        return out.child(note("No fans are turning on the motherboard's headers.", k));
    }
    for fan in fans {
        out = out.child(board_fan(s, k, fan));
    }
    out.child(note(
        if s.snap.board_controllable {
            format!("These follow the hotter of CPU and GPU, and run at full speed from {BOARD_FULL} °C. The motherboard eases them to a new speed, so big changes take up to 30 seconds. The BIOS takes over within 30 seconds of quitting the app.")
        } else {
            "The loaded driver can only show speeds. The README explains how to control them.".into()
        },
        k,
    ))
}

fn board_fan(s: &State, k: &Kit, fan: &Fan) -> El {
    let id = fan.id;
    let key = format!("board-{id}");
    let speed = fan.duty.map_or_else(|| format!("{} rpm", fan.rpm), |duty| format!("{} rpm · {duty}%", fan.rpm));
    let mut head = row().w_full().min_h(28.0).gap(16.0).items_center()
        .child(text(fan.name.as_str()).font(k.ty.ui_medium).color(k.c.text_base).w(120.0))
        .child(text(speed).font(k.ty.ui).color(k.c.text_muted).grow(1.0));
    let saved = s.config.board.get(&id);
    // Channel 9 is a second pump header the driver can only read.
    if s.snap.board_controllable && fan.duty.is_some() {
        let mut names = vec!["BIOS"];
        names.extend(Profile::ALL.map(Profile::name));
        let picked = saved.map_or(Some(0), |c| Profile::ALL.iter().position(|p| *p == c.profile).map(|i| i + 1));
        head = head.child(
            SegmentedControl::new(&names, picked)
                .key(format!("{key}-profile"))
                .label(format!("{} profile", fan.name))
                .fit()
                .on_pick(move |s: &mut State, i, _| match i.checked_sub(1) {
                    None => s.release_board(id),
                    Some(i) => s.edit_board(id, true, |c| c.pick(Channel::Fan, Profile::ALL[i])),
                })
                .build(k),
        );
    }
    let mut out = col().key(key.clone()).w_full().gap(10.0).child(head);
    match saved {
        Some(c) if c.profile == Profile::Fixed => {
            out = out.child(duty_slider(k, format!("{key}-fixed"), "Speed", c.fixed.max(fan.min()), fan.min(), move |s, v, done| {
                s.edit_board(id, done, |c| c.fixed = v);
            }));
        }
        Some(c) if c.profile == Profile::Custom => {
            for (i, t) in BOARD_POINTS.into_iter().enumerate() {
                out = out.child(duty_slider(k, format!("{key}-at-{t}"), &format!("At {t} °C"), c.custom[i].max(fan.min()), fan.min(), move |s, v, done| {
                    s.edit_board(id, done, |c| c.set_point(i, v));
                }));
            }
        }
        _ => {}
    }
    out
}

fn cooling_card(s: &State, k: &Kit, channel: Channel, title: &str, key: &'static str) -> El {
    let saved = s.config.cooling(channel);
    let fallback = Cooling::new(channel);
    let cooling = saved.unwrap_or(&fallback);
    let min = Cooling::min(channel);

    let profiles = SegmentedControl::new(
        &Profile::ALL.map(Profile::name),
        saved.and_then(|c| Profile::ALL.iter().position(|p| *p == c.profile)),
    )
    .key(format!("{key}-profile"))
    .label(format!("{title} profile"))
    .fit()
    .on_pick(move |s: &mut State, i, _| {
        s.edit_cooling(channel, true, |c| c.pick(channel, Profile::ALL[i]));
    })
    .build(k);

    let mut out = card(key, k).grow(1.0).min_w(0.0).child(heading(title, k)).child(profiles);
    if saved.is_none() {
        return out.child(note("Running on the cooler's own setting. Pick a profile to take over.", k));
    }

    match cooling.profile {
        Profile::Fixed => {
            out = out.child(duty_slider(k, format!("{key}-fixed"), "Speed", cooling.fixed, min, move |s, v, done| {
                s.edit_cooling(channel, done, |c| c.fixed = v);
            }));
        }
        Profile::Custom => {
            for (i, t) in POINTS.into_iter().enumerate() {
                out = out.child(duty_slider(k, format!("{key}-at-{t}"), &format!("At {t} °C"), cooling.custom[i], min, move |s, v, done| {
                    s.edit_cooling(channel, done, |c| c.set_point(i, v));
                }));
            }
        }
        _ => {
            let curve = cooling.curve(channel);
            out = out.child(
                LineChart::new(format!("{key}-curve"))
                    .label(format!("{title} speed by coolant temperature"))
                    .labels((20..60).map(|t| format!("{t}°")))
                    .max_x_labels(5)
                    .series_colored("Speed", curve.map(f32::from).to_vec(), k.c.text_accent)
                    .range(0.0, 100.0)
                    .height(170.0)
                    .format(|v| format!("{v:.0}%"))
                    .build(k),
            );
        }
    }
    let behavior = if cooling.profile == Profile::Fixed { "Holds this speed" } else { "Follows the coolant temperature" };
    out.child(note(format!("{behavior}, and runs at full speed from 59 °C. The cooler does this itself, even with the app closed, but forgets it when the PC restarts."), k))
}

fn duty_slider(k: &Kit, key: String, label: &str, value: u8, min: u8, set: impl Fn(&mut State, u8, bool) + 'static) -> El {
    let slider = Slider::new(key, f32::from(value))
        .range(f32::from(min)..=100.0)
        .step(1.0)
        .label(label)
        .hide_label()
        .value_text(format!("{value}%"))
        .fill()
        .on_change(move |s: &mut State, v, done| set(s, v.round() as u8, done))
        .build(k);
    setting(
        label,
        row().grow(1.0).min_w(0.0).gap(12.0).items_center()
            .child(row().grow(1.0).min_w(0.0).child(slider))
            .child(text(format!("{value}%")).font(k.ty.ui_medium).color(k.c.text_base).w(40.0)),
        k,
    )
}

fn swatch(rgb: Rgb) -> Color {
    hsv(rgb).to_color()
}

fn lighting_page(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    if s.snap.zones.is_empty() {
        return card("lighting", k).w_full().child(note("No lights found yet.", k));
    }

    let mut zones = card("zones", k).w(250.0).gap(6.0).child(heading("Zones", k));
    let all = (None, "All zones".to_owned(), format!("{} zones", s.snap.zones.len()));
    let each = s.snap.zones.iter().map(|z| (Some(z.id.clone()), z.name.clone(), z.detail.clone()));
    for (i, (id, name, detail)) in std::iter::once(all).chain(each).enumerate() {
        let chosen = s.zone == id;
        let light = id.as_ref().and_then(|id| s.config.lights.get(id));
        let shown = light.and_then(|l| {
            let parameters = &s.effects.get(&l.effect)?.document.parameters;
            parameters.iter().find_map(|p| l.colors(p).first().copied())
        });
        let mut dot = el().size(12.0, 12.0).radius(6.0).border(1.0, k.c.border_strong);
        if let Some(rgb) = shown {
            dot = dot.fill(swatch(rgb));
        }
        zones = zones.child(
            row().key(format!("zone-{i}")).role("radio").checked(chosen).label(name.clone()).focusable(true)
                .w_full().px(10.0).py(8.0).gap(10.0).items_center().radius(8.0).cursor(Cursor::Pointer)
                .fill(if chosen { k.c.layer_03 } else { k.c.layer_01 })
                .hover(k.c.hover)
                .on_press(move |s: &mut State| {
                    s.zone = id.clone();
                    s.color = (0, 0);
                    s.sync_picker();
                })
                .child(dot)
                .child(
                    col().grow(1.0).min_w(0.0)
                        .child(text(name).font(k.ty.ui_medium).color(k.c.text_base))
                        .child(text(detail).font(k.ty.small).color(k.c.text_muted)),
                ),
        );
    }

    for problem in [&s.snap.gpu_error, &s.snap.headers_error, &s.snap.headset_error, &s.snap.mouse_error, &s.snap.keyboard_error].into_iter().flatten() {
        zones = zones.child(note(problem.as_str(), k));
    }

    let light = s.light();
    let effect = s.effects.get(&light.effect);
    let (ids, names): (Vec<String>, Vec<&str>) = s.effects.iter().map(|e| (e.id.clone(), e.name())).unzip();
    let chosen = ids.iter().position(|id| *id == light.effect);
    let effects = dropdown(s, k, layer, EFFECT, "Effect", &names, chosen, move |s, i| {
        s.edit_light(true, |l| l.pick(&ids[i]));
        s.color = (0, 0);
        s.sync_picker();
    });
    let add = Button::new("Add…").variant(ButtonVariant::Ghost).on_press(choose_effect).build(k).key("effect-add");
    let mut editor = card("editor", k).grow(1.0).min_w(0.0)
        .child(setting("Effect", row().gap(8.0).items_center().child(effects).child(add), k));

    match effect {
        Some(effect) => {
            if let Some(about) = &effect.document.metadata.description {
                editor = editor.child(note(about.as_str(), k));
            }
            let slots = s.slots();
            for (p, parameter) in effect.document.parameters.iter().enumerate() {
                if let Some(control) = parameter_control(s, k, layer, &light, p, parameter, slots.len()) {
                    editor = editor.child(setting(parameter.label(), control, k));
                }
            }
            if let Some((p, _, _)) = slots.first() {
                let label = if slots.len() == 1 { effect.document.parameters[*p].label() } else { "" };
                editor = editor.child(setting(label, picker(s.picked, State::pick_color, k), k));
            }
            if s.targets().iter().any(|id| id.starts_with("mouse")) {
                editor = editor.child(note("A wireless mouse turns its lights off when you leave it alone for a while, to save its battery.", k));
            }
            if s.targets().iter().any(|id| id.starts_with("keyboard")) {
                editor = editor.child(note("The keyboard has one brightness for all its keys. Where an effect fades, each key is either lit or dark.", k));
            }
            if Show::new(effect, &light).is_ok_and(|show| show.animated()) {
                let speeds = SegmentedControl::new(&SPEEDS, Some(usize::from(light.speed.min(4)))).key("speed").label("Speed").fit()
                    .on_pick(|s: &mut State, i, _| s.edit_light(true, |l| l.speed = i as u8))
                    .build(k);
                editor = editor.child(setting("Speed", speeds, k));
                editor = editor.child(note("The app draws moving effects, so they stop where they are when you quit it. The tray counts as running.", k));
                if s.targets().iter().any(|id| id.starts_with("gpu")) {
                    editor = editor.child(note("Each fan on the graphics card shows one color at a time.", k));
                }
            }
        }
        None => editor = editor.child(note(format!("The effect file {} is gone. Pick another effect, or add it again.", light.effect), k)),
    }
    if let Some(header) = s.header() {
        editor = editor.child(setting("LEDs", header_leds(s, k, header), k)).child(note(
            "How many LEDs are plugged into this header, in total. The board can't tell. Effects then run along them; on \"One color\" the whole header changes together.",
            k,
        ));
    }
    if s.targets().iter().all(|id| !s.config.lights.contains_key(id)) {
        editor = editor.child(note("Not set from here yet. Your first change takes over from the current lighting.", k));
    }
    row().key("lighting").w_full().gap(16.0).child(zones).child(editor).on_drop_files(|s: &mut State, files: &[PathBuf], _: &mut Tx| {
        match files.iter().find(|p| effects::is_effect(p)) {
            Some(path) => s.add_effect(path),
            None => s.notice = Some("That isn't a lighting effect. Effects are .rexf files.".into()),
        }
    })
}

fn header_leds(s: &State, k: &Kit, header: u8) -> El {
    let count = s.config.leds_on_header(header);
    let shown = if count == 1 { "One color".to_owned() } else { count.to_string() };
    let slider = Slider::new("header-leds", f32::from(count))
        .range(1.0..=f32::from(MAX_LEDS))
        .step(1.0)
        .label("LEDs")
        .hide_label()
        .value_text(shown.as_str())
        .fill()
        .on_change(move |s: &mut State, v, done| s.set_header_leds(header, v.round() as u8, done))
        .build(k);
    row().grow(1.0).min_w(0.0).gap(12.0).items_center()
        .child(row().grow(1.0).min_w(0.0).child(slider))
        .child(text(shown).font(k.ty.ui_medium).color(k.c.text_base).w(72.0))
}

/// The control for one of an effect's settings. A lone color has none here, as the picker is enough.
fn parameter_control(s: &State, k: &Kit, layer: &mut Vec<El>, light: &Light, p: usize, parameter: &Parameter, colors: usize) -> Option<El> {
    let (id, label) = (parameter.id.clone(), parameter.label().to_owned());
    let key = format!("setting-{id}");
    Some(match (&parameter.kind, light.value(parameter)) {
        (ParameterKind::Number { min, max, step, unit, .. }, Value::Number(value)) => {
            let step = step.unwrap_or((max - min) / 100.0);
            let digits = if step >= 1.0 { 0 } else if step >= 0.1 { 1 } else { 2 };
            let gap = if unit.as_deref().is_some_and(|u| u != "°") { " " } else { "" };
            let shown = format!("{value:.digits$}{gap}{}", unit.as_deref().unwrap_or_default());
            let slider = Slider::new(key, value as f32)
                .range(*min as f32..=*max as f32)
                .step(step as f32)
                .label(label)
                .hide_label()
                .value_text(shown.as_str())
                .fill()
                .on_change(move |s: &mut State, v, done| {
                    s.edit_light(done, |l| drop(l.values.insert(id.clone(), Value::Number(f64::from(v)))));
                })
                .build(k);
            row().grow(1.0).min_w(0.0).gap(12.0).items_center()
                .child(row().grow(1.0).min_w(0.0).child(slider))
                .child(text(shown).font(k.ty.ui_medium).color(k.c.text_base).w(56.0))
        }
        (ParameterKind::Boolean { .. }, Value::Boolean(on)) => Switch::new(on).key(key).label(label).hide_label()
            .on_toggle(move |s: &mut State| s.edit_light(true, |l| drop(l.values.insert(id.clone(), Value::Boolean(!on)))))
            .build(k),
        (ParameterKind::Choice { options, .. }, Value::Text(chosen)) => {
            let names: Vec<&str> = options.iter().map(|o| o.label.as_deref().unwrap_or(&o.id)).collect();
            let picks: Vec<String> = options.iter().map(|o| o.id.clone()).collect();
            let current = picks.iter().position(|o| *o == chosen);
            dropdown(s, k, layer, &key, &label, &names, current, move |s, i| {
                s.edit_light(true, |l| drop(l.values.insert(id.clone(), Value::Text(picks[i].clone()))));
            })
        }
        (ParameterKind::Color { .. }, _) if colors == 1 => return None,
        (ParameterKind::Color { .. } | ParameterKind::Palette { .. }, _) => {
            let rgbs = light.colors(parameter);
            let mut lines = col().gap(8.0);
            for (line, some) in rgbs.chunks(SWATCHES).enumerate() {
                let mut chips = row().gap(8.0).items_center();
                for (n, rgb) in some.iter().enumerate() {
                    let slot = (p, line * SWATCHES + n);
                    let chosen = s.color == slot;
                    let name = if rgbs.len() > 1 { format!("{label} {}", slot.1 + 1) } else { label.clone() };
                    chips = chips.child(
                        el().key(format!("color-{p}-{}", slot.1)).role("radio").checked(chosen).label(name)
                            .focusable(true).size(26.0, 26.0).radius(13.0).fill(swatch(*rgb)).cursor(Cursor::Pointer)
                            .border(if chosen { 3.0 } else { 1.0 }, if chosen { k.c.text_base } else { k.c.border_strong })
                            .on_press(move |s: &mut State| {
                                s.color = slot;
                                s.sync_picker();
                            }),
                    );
                }
                lines = lines.child(chips);
            }
            if let ParameterKind::Palette { min_stops, max_stops, .. } = &parameter.kind {
                let mut buttons = row().gap(8.0);
                if rgbs.len() < max_stops.unwrap_or(rexf::MAX_STOPS) {
                    buttons = buttons.child(
                        Button::new("Add color").variant(ButtonVariant::Ghost)
                            .on_press(move |s: &mut State| s.add_color(p))
                            .build(k).key(format!("color-add-{p}")),
                    );
                }
                if rgbs.len() > min_stops.unwrap_or(1) && s.color.0 == p {
                    buttons = buttons.child(
                        Button::new("Remove color").variant(ButtonVariant::Ghost)
                            .on_press(move |s: &mut State| s.remove_color(p))
                            .build(k).key(format!("color-remove-{p}")),
                    );
                }
                lines = lines.child(buttons);
            }
            lines
        }
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn dropdown(
    s: &State, k: &Kit, layer: &mut Vec<El>, key: &str, label: &str, names: &[&str], chosen: Option<usize>,
    pick: impl Fn(&mut State, usize) + Clone + 'static,
) -> El {
    // Names may repeat, as anyone can write an effect, so choices are told apart by position.
    let names: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let before = names[..i].iter().filter(|n| *n == name).count();
            if before == 0 { (*name).to_owned() } else { format!("{name} ({})", before + 1) }
        })
        .collect();
    let toggled = key.to_owned();
    let current = chosen.map(|i| names[i].clone());
    Select::new(key, &names)
        .label(label)
        .appearance(SelectAppearance::Field)
        .width(200.0)
        .menu_width(200.0)
        .max_height(430.0)
        .current(current.as_deref())
        .open(s.open.as_deref() == Some(key))
        .on_toggle(move |s: &mut State| s.open = if s.open.as_ref() == Some(&toggled) { None } else { Some(toggled.clone()) })
        .on_close(|s: &mut State| s.open = None)
        .on_choose(move |s: &mut State, name: &str, _| {
            s.open = None;
            if let Some(i) = names.iter().position(|n| n == name) {
                pick(s, i);
            }
        })
        .build(k, layer)
}

fn mouse_page(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let lone = |copy: &str| card("mouse", k).w_full().child(note(copy, k));
    let Some((model, buttons)) = &s.snap.mouse else {
        return lone(s.snap.mouse_error.as_deref().unwrap_or("No Logitech G502 found. If it is wireless, move it to wake it up."));
    };
    let Some(buttons) = buttons else { return lone("This mouse can't store what its buttons do in a way this app knows.") };
    let layer_now = usize::from(s.shifted && buttons.has_shift);
    let nothing = if layer_now == 1 { "Not set" } else { "Off" };

    let mut list = card("buttons", k).w(290.0).gap(4.0).child(heading(model, k));
    for (i, (name, actions)) in buttons.buttons.iter().enumerate() {
        let chosen = s.button == i;
        let action = if actions[layer_now] == Action::Off { nothing.to_owned() } else { actions[layer_now].name() };
        list = list.child(
            row().key(format!("button-{i}")).role("radio").checked(chosen).label(name.clone()).focusable(true)
                .w_full().px(10.0).py(8.0).gap(10.0).items_center().justify_between().radius(8.0).cursor(Cursor::Pointer)
                .fill(if chosen { k.c.layer_03 } else { k.c.layer_01 })
                .hover(k.c.hover)
                .on_press(move |s: &mut State| {
                    s.button = i;
                    s.kind = None;
                })
                .child(text(name.clone()).font(k.ty.ui_medium).color(k.c.text_base))
                .child(text(action).font(k.ty.small).color(k.c.text_muted).truncate()),
        );
    }

    let mut editor = card("button-editor", k).grow(1.0).min_w(0.0);
    if buttons.has_shift {
        let layers = SegmentedControl::new(&["Alone", "With G-Shift held"], Some(layer_now)).key("layer").label("When pressed").fit()
            .on_pick(|s: &mut State, i, _| {
                s.shifted = i == 1;
                s.kind = None;
            })
            .build(k);
        editor = editor.child(setting("When pressed", layers, k));
        let reachable = buttons.buttons.iter().any(|(_, a)| a[0] == Action::Special(mouse::SHIFT));
        if layer_now == 1 && !reachable {
            editor = editor.child(note("No button is G-Shift yet. To use this, set one to \"G-Shift (hold)\" under \"Alone\".", k));
        }
    }
    if let Some((name, actions)) = buttons.buttons.get(s.button) {
        let action = actions[layer_now];
        let left_clicks = buttons.buttons.iter().filter(|(_, a)| a[0] == LEFT_CLICK).count();
        if layer_now == 0 && action == LEFT_CLICK && left_clicks == 1 {
            editor = editor.child(heading(name, k))
                .child(note("This is the only left click, so it stays. Set another button to left click first to change this one.", k));
        } else {
            editor = action_editor(s, k, layer, editor.child(heading(name, k)), action);
        }
    }
    if let Some(problem) = &s.snap.buttons_error {
        editor = editor.child(Callout::danger().description(problem.as_str()).build(k).key("buttons-error"));
    }
    editor = editor.child(note(
        "Saved on the mouse itself, so buttons work without this app and on other computers. Keys are named as on a US keyboard.",
        k,
    ));
    if buttons.restorable {
        let restore = Button::new("Restore old buttons").on_press(|s: &mut State| {
            s.kind = None;
            s.send(Cmd::RestoreButtons);
        });
        editor = editor.child(row().gap(12.0).items_center().child(restore.build(k).key("restore")))
            .child(note("Puts every button back to what it did before you first changed one here.", k));
    }
    row().key("mouse").w_full().gap(16.0).child(list).child(editor)
}

/// The controls for what one mouse button does.
fn action_editor(s: &State, k: &Kit, layer: &mut Vec<El>, mut editor: El, action: Action) -> El {
    let current = match action {
        Action::Mouse(_) => Some(0),
        Action::Key { .. } => Some(1),
        Action::Media(_) => Some(2),
        Action::Special(_) => Some(3),
        Action::Off => Some(4),
        Action::Other(_) => None,
    };
    let kind = s.kind.or(current);
    let kinds = SegmentedControl::new(&KINDS, kind).key("kind").label("Does").fit()
        .on_pick(|s: &mut State, i, _| {
            if i == KINDS.len() - 1 { s.assign(Action::Off) } else { s.kind = Some(i) }
        })
        .build(k);
    editor = editor.child(setting("Does", kinds, k));

    fn choices<T: Copy>(all: &[(T, &str)], make: fn(T) -> Action) -> Vec<(Action, String)> {
        all.iter().map(|(value, name)| (make(*value), (*name).to_owned())).collect()
    }
    let held = match action {
        Action::Key { modifiers, .. } if kind == current => modifiers,
        _ => 0,
    };
    let (label, mut options) = match kind {
        Some(0) => ("Button", choices(&mouse::MOUSE, Action::Mouse)),
        Some(1) => ("Key", mouse::keys().into_iter().map(|(key, name)| (Action::Key { modifiers: held, key }, name)).collect()),
        Some(2) => ("Media key", choices(&mouse::MEDIA, Action::Media)),
        Some(3) => ("Function", choices(&mouse::SPECIAL, Action::Special)),
        Some(_) => return editor,
        None => return editor.child(note(format!("{} that this app can't make. Picking anything here replaces it.", action.name()), k)),
    };
    // Something set by another program is listed too, so that it shows.
    let modifiers_only = matches!(action, Action::Key { key: 0, .. });
    if kind == current && !modifiers_only && options.iter().all(|(a, _)| *a != action) {
        options.push((action, action.name()));
    }
    let chosen = options.iter().position(|(a, _)| *a == action);
    let (actions, names): (Vec<Action>, Vec<String>) = options.into_iter().unzip();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    editor = editor.child(setting(label, dropdown(s, k, layer, ACTION, label, &names, chosen, move |s, i| s.assign(actions[i])), k));

    if kind == Some(1) {
        let key = match action {
            Action::Key { key, .. } if kind == current => key,
            _ => 0,
        };
        let mut switches = row().gap(18.0).items_center();
        for (bits, name) in mouse::MODIFIERS {
            let on = held & bits != 0;
            switches = switches.child(
                Switch::new(on).key(format!("held-{name}")).label(name)
                    .on_toggle(move |s: &mut State| {
                        let modifiers = if on { held & !bits } else { held | bits & mouse::LEFT_MODIFIERS };
                        s.assign(if (modifiers, key) == (0, 0) { Action::Off } else { Action::Key { modifiers, key } });
                        s.kind = Some(1);
                    })
                    .build(k),
            );
        }
        editor = editor.child(setting("Held with it", switches, k));
    }
    editor
}

fn keyboard_page(s: &State, k: &Kit, layer: &mut Vec<El>, window: f32) -> El {
    let Some(seen) = &s.snap.keyboard else {
        let copy = s.snap.keyboard_error.as_deref().unwrap_or("No Keychron K2 Max found. Connect it with its cable and slide the switch on its side to Cable.");
        return card("keyboard", k).w_full().child(note(copy, k));
    };
    let layer_now = s.layer();
    let windows = layer_now >= keyboard::layer(true, false);
    let codes = seen.codes.get(layer_now).map_or(&[][..], Vec::as_slice);
    let below = seen.codes.get(keyboard::layer(windows, false)).map_or(&[][..], Vec::as_slice);

    let side = SegmentedControl::new(&["Win/Android", "Mac/iOS"], Some(usize::from(!windows))).key("side").label("Switch on").fit()
        .on_pick(|s: &mut State, i, _| {
            s.windows = Some(i == 0);
            s.kind = None;
        })
        .build(k);
    let held = SegmentedControl::new(&["Alone", "With Fn held"], Some(usize::from(s.with_fn))).key("layer").label("When pressed").fit()
        .on_pick(|s: &mut State, i, _| {
            s.with_fn = i == 1;
            s.kind = None;
        })
        .build(k);
    let head = row().w_full().gap(12.0).items_center()
        .child(heading(keyboard::MODEL, k).grow(1.0))
        .child(text("Switch on").font(k.ty.ui).color(k.c.text_muted)).child(side)
        .child(held);

    let keys = keyboard::keys();
    let unit = ((window - AROUND_KEYS + KEY_GAP) / 16.0).min(WIDEST_KEY);
    let mut picture = col().key("keys").gap(KEY_GAP);
    for same_row in keys.iter().enumerate().collect::<Vec<_>>().chunk_by(|a, b| a.1.row == b.1.row) {
        let mut line = row().gap(KEY_GAP);
        for (i, key) in same_row {
            let i = *i;
            let chosen = s.key == i;
            let code = codes.get(i).copied().unwrap_or(keyboard::OFF);
            // Keys Fn doesn't change show what they do anyway, but faintly.
            let (shown, color) = match code {
                keyboard::SAME => (below.get(i).copied().unwrap_or(keyboard::OFF).short(), k.c.text_faint),
                code => (code.short(), k.c.text_base),
            };
            line = line.child(
                row().key(format!("key-{i}")).role("radio").checked(chosen).label(format!("{} key", key.name)).focusable(true)
                    .size(key.width * unit - KEY_GAP, 40.0).px(3.0).center().radius(7.0).cursor(Cursor::Pointer)
                    .fill(if chosen { k.c.layer_03 } else { k.c.layer_02 })
                    .border(if chosen { 2.0 } else { 1.0 }, if chosen { k.c.text_accent } else { k.c.border_muted })
                    .hover(k.c.hover)
                    .on_press(move |s: &mut State| {
                        s.key = i;
                        s.kind = None;
                    })
                    .child(text(shown).font(k.ty.small).color(color).truncate()),
            );
        }
        picture = picture.child(line);
    }
    let picture = card("keyboard-picture", k).w_full().child(head).child(picture);

    let mut editor = card("key-editor", k).grow(1.0).min_w(0.0);
    if s.with_fn && !below.iter().any(|c| *c == keyboard::special(layer_now)[0].0) {
        editor = editor.child(note("No key is Fn on this side of the switch. To use this, set one to \"Fn (hold)\" under \"Alone\".", k));
    }
    if let (Some(key), Some(code)) = (keys.get(s.key), codes.get(s.key)) {
        editor = key_editor(s, k, layer, editor.child(heading(&format!("{} key", key.name), k)), *code);
    }
    if let Some(problem) = &s.snap.keys_error {
        editor = editor.child(Callout::danger().description(problem.as_str()).build(k).key("keys-error"));
    }
    editor = editor.child(note(
        "Saved on the keyboard itself, so keys work without this app, over 2.4 GHz and Bluetooth, and on other computers. Keys are named as on a US keyboard.",
        k,
    ));
    if seen.restorable {
        let restore = Button::new("Restore old keys").on_press(|s: &mut State| {
            s.kind = None;
            s.send(Cmd::RestoreKeys);
        });
        editor = editor.child(row().child(restore.build(k).key("restore-keys")))
            .child(note("Puts every key back to what it did before you first changed one here, on both sides of the switch.", k));
    }

    let lower = row().w_full().gap(16.0).child(editor).child(glow_card(s, k, layer, seen));
    col().key("keyboard").w_full().gap(16.0).child(picture).child(lower)
}

/// The controls for what one key does.
fn key_editor(s: &State, k: &Kit, layer: &mut Vec<El>, mut editor: El, code: Code) -> El {
    let named = |all: &[(Code, &str)]| -> Vec<(Code, String)> { all.iter().map(|(c, name)| (*c, (*name).to_owned())).collect() };
    let is_in = |all: &[(Code, &str)]| all.iter().any(|(c, _)| *c == code);
    let current = match code {
        keyboard::SAME => 0,
        keyboard::OFF => 5,
        _ if is_in(&keyboard::MEDIA) => 2,
        _ if is_in(&keyboard::MOUSE) => 3,
        _ if code.parts().is_some() => 1,
        _ => 4,
    };
    let kind = s.kind.unwrap_or(current);
    let first = usize::from(!s.with_fn);
    let kinds = SegmentedControl::new(&KEY_KINDS[first..], kind.checked_sub(first)).key("kind").label("Does").fit()
        .on_pick(move |s: &mut State, i, _| match i + first {
            0 => s.assign_key(keyboard::SAME),
            5 => s.assign_key(keyboard::OFF),
            kind => s.kind = Some(kind),
        })
        .build(k);
    editor = editor.child(row().child(kinds));

    let (held, key) = code.parts().filter(|_| kind == current).unwrap_or((0, 0));
    let (label, mut options) = match kind {
        1 => ("Key", keyboard::key_choices().into_iter().map(|(key, name)| (Code::of(held, key), name)).collect()),
        2 => ("Media key", named(&keyboard::MEDIA)),
        3 => ("Button", named(&keyboard::MOUSE)),
        4 => ("Function", keyboard::special(s.layer())),
        0 => return editor.child(note("Does the same as without Fn.", k)),
        _ => return editor,
    };
    // Something set by another program is listed too, so that it shows.
    let modifiers_only = kind == 1 && key == 0;
    if kind == current && !modifiers_only && options.iter().all(|(c, _)| *c != code) {
        options.push((code, code.name()));
    }
    let chosen = options.iter().position(|(c, _)| *c == code).filter(|_| !modifiers_only);
    let (codes, names): (Vec<Code>, Vec<String>) = options.into_iter().unzip();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    editor = editor.child(setting(label, dropdown(s, k, layer, ACTION, label, &names, chosen, move |s, i| s.assign_key(codes[i])), k));

    if kind == 1 {
        let mut switches = row().gap(18.0).items_center();
        for (bits, name) in mouse::MODIFIERS {
            let on = held & bits != 0;
            switches = switches.child(
                Switch::new(on).key(format!("held-{name}")).label(name)
                    .on_toggle(move |s: &mut State| {
                        s.assign_key(Code::of(held ^ (bits & mouse::LEFT_MODIFIERS), key));
                        s.kind = Some(1);
                    })
                    .build(k),
            );
        }
        editor = editor.child(setting("Held with it", switches, k));
    }
    editor
}

/// The lighting the keyboard plays by itself.
fn glow_card(s: &State, k: &Kit, layer: &mut Vec<El>, seen: &keyboard::Seen) -> El {
    let glow = seen.glow;
    let mut out = card("glow", k).w(GLOW_CARD).child(heading("Lighting on its own", k)).child(note(
        "Saved on the keyboard, for when this app isn't playing an effect on it: over 2.4 GHz and Bluetooth, and with the app closed.",
        k,
    ));
    if !seen.each_key {
        out = out.child(note(format!("Effects from the Lighting page need firmware 1.1 or newer. This keyboard has {}.", seen.firmware), k));
    }
    if seen.playing {
        out = out.child(
            row().gap(12.0).items_center()
                .child(note("An effect from the Lighting page is playing now.", k).grow(1.0).min_w(0.0))
                .child(Button::new("Use this instead").on_press(State::release_keyboard).build(k).key("glow-now")),
        );
    }
    let chosen = usize::from(glow.effect);
    let names = GLOWS.map(|g| g.0);
    let effects = dropdown(s, k, layer, "glow", "Keyboard effect", &names, (chosen < GLOWS.len()).then_some(chosen), |s, i| {
        s.edit_glow(true, |g| g.effect = i as u8);
    });
    out = out.child(setting("Effect", effects, k));
    let Some((_, has_speed, has_color)) = GLOWS.get(chosen) else {
        return out.child(note("It shows colors made in another program, such as Keychron Launcher. Picking an effect here replaces them.", k));
    };
    if chosen == 0 {
        return out;
    }
    let percent = |v: u8| (f32::from(v) / 2.55).round() as u8;
    let value = |percent: u8| (f32::from(percent) * 2.55).round() as u8;
    out = out.child(duty_slider(k, "glow-brightness".into(), "Brightness", percent(glow.brightness), 20, move |s, v, done| {
        s.edit_glow(done, |g| g.brightness = value(v));
    }));
    if *has_speed {
        out = out.child(duty_slider(k, "glow-speed".into(), "Speed", percent(glow.speed), 0, move |s, v, done| {
            s.edit_glow(done, |g| g.speed = value(v));
        }));
    }
    if *has_color {
        out = out.child(picker(s.glow, |s, color, done| {
            s.glow = color;
            s.edit_glow(done, |g| g.set_rgb(color.to_srgb8()));
        }, k));
    }
    out
}

fn picker(color: Hsv, set: fn(&mut State, Hsv, bool), k: &Kit) -> El {
    let swatches = PALETTE.map(|c| Hsv::from_hex(c).expect("valid color"));
    ColorPicker::new(color)
        .size(300.0, 150.0)
        .swatches(swatches)
        .on_change(move |s: &mut State, c, _| set(s, c, false))
        .on_commit(move |s: &mut State, c, _| set(s, c, true))
        .build(k)
}

fn display_page(s: &State, k: &Kit) -> El {
    let choice = match &s.config.screen {
        None => None,
        Some(Screen::BuiltIn) => Some(0),
        Some(Screen::Temperatures) => Some(1),
        Some(Screen::Media(_)) => Some(2),
    };

    const SIZE: f32 = 240.0;
    let mut face = el().key("lcd").role("img").label("Display preview").size(SIZE, SIZE).radius(SIZE / 2.0).center()
        .fill(k.c.black).border(6.0, k.c.layer_03);
    face = match (&s.preview, choice) {
        (Some(pixels), Some(1 | 2)) => face.pixels(pixels),
        (_, Some(0)) => face.child(text("Coolant").font(k.ty.ui).color(k.c.text_muted)),
        _ => face.child(text("No preview").font(k.ty.ui).color(k.c.text_faint)),
    };
    let mut left = card("preview", k).w(280.0).items_center().child(face);
    if s.snap.busy {
        left = left.child(Badge::new("Preparing…").variant(BadgeVariant::Accent).build(k));
    }

    let screens = SegmentedControl::new(&["Built-in", "Temperatures", "Image or GIF"], choice)
        .key("screen")
        .label("Screen")
        .fit()
        .on_pick(|s: &mut State, i, tx| match i {
            0 => s.set_screen(Screen::BuiltIn),
            1 => s.set_screen(Screen::Temperatures),
            _ => choose_media(s, tx),
        })
        .build(k);
    let mut right = card("screen-settings", k).grow(1.0).min_w(0.0).child(setting("Show", screens, k));

    match &s.config.screen {
        None => right = right.child(note("Nothing has been set from here yet.", k)),
        Some(Screen::BuiltIn) => right = right.child(note("The cooler's own coolant temperature screen.", k)),
        Some(Screen::Temperatures) => {
            let mut sources = row().gap(18.0).items_center();
            for source in Source::ALL {
                let on = s.config.sources.contains(&source);
                sources = sources.child(
                    Switch::new(on).key(format!("source-{}", source.name())).label(source.name())
                        .on_toggle(move |s: &mut State| {
                            let mut chosen = s.config.sources.clone();
                            if on { chosen.retain(|c| *c != source) } else { chosen.push(source) }
                            // An empty screen isn't useful, so the last one stays on.
                            if !chosen.is_empty() {
                                s.config.sources = Source::ALL.into_iter().filter(|c| chosen.contains(c)).collect();
                                s.send_style(true);
                            }
                        })
                        .build(k),
                );
            }
            right = right.child(setting("Readings", sources, k)).child(setting(
                "Gauge",
                picker(s.accent, |s, c, done| {
                    s.accent = c;
                    s.config.accent = c.to_srgb8();
                    s.send_style(done);
                }, k),
                k,
            ));
        }
        Some(Screen::Media(path)) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            right = right.child(setting(
                "File",
                row().grow(1.0).min_w(0.0).gap(12.0).items_center()
                    .child(text(name).font(k.ty.ui).color(k.c.text_base).truncate())
                    .child(Button::new("Choose…").on_press(choose_media).build(k).key("choose")),
                k,
            ));
        }
    }
    if let Some(problem) = &s.snap.screen_error {
        right = right.child(Callout::danger().description(problem.as_str()).build(k).key("screen-error"));
    }

    if let Some(panel) = s.snap.panel {
        right = right
            .child(duty_slider(k, "brightness".into(), "Brightness", panel.brightness, 0, |s, v, _| {
                s.edit_panel(|p| p.brightness = v);
            }))
            .child(setting(
                "Rotation",
                SegmentedControl::new(&["0°", "90°", "180°", "270°"], Some(usize::from(panel.rotation))).key("rotation").label("Rotation")
                    .fit()
                    .on_pick(|s: &mut State, i, _| s.edit_panel(|p| p.rotation = i as u8))
                    .build(k),
                k,
            ));
    }
    right = right.child(note("You can also drop an image or GIF anywhere on this page.", k));

    row().key("display").w_full().gap(16.0).child(left).child(right)
        .on_drop_files(|s: &mut State, files: &[PathBuf], _: &mut Tx| s.set_media(files))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use rune::{Env, Runtime};

    use super::*;

    struct Ui {
        rt: Runtime<State>,
        sent: Receiver<Cmd>,
        now: f64,
    }

    /// The real interface on sample data, with commands caught instead of reaching hardware.
    fn ui(tab: Tab) -> Ui {
        ui_with(tab, |_| {})
    }

    fn ui_with(tab: Tab, change: impl FnOnce(&mut State)) -> Ui {
        let (tx, sent) = channel();
        let mut state = State::new(Config::default(), Library::built_in());
        demo(&mut state);
        state.tab = tab;
        state.worker = Some(tx);
        state.can_save = false;
        change(&mut state);
        let mut ui = Ui { rt: Runtime::new(state, view, (1040.0, 720.0), Env { system_dark: true, scale: 1.0 }), sent, now: 0.0 };
        ui.settle();
        ui
    }

    impl Ui {
        fn settle(&mut self) {
            for _ in 0..40 {
                self.rt.frame(self.now);
                self.now += 1.0 / 60.0;
            }
        }

        /// Clicks the control with this accessible name.
        fn click(&mut self, name: &str) {
            self.click_from(None, name);
        }

        /// Clicks a control inside the named group, for names that appear more than once.
        fn click_in(&mut self, group: &str, name: &str) {
            self.click_from(Some(group), name);
        }

        fn click_from(&mut self, group: Option<&str>, name: &str) {
            fn within<'a>(node: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
                if node["name"] == name { Some(node) } else { node["children"].as_array()?.iter().find_map(|c| within(c, name)) }
            }
            fn find(node: &serde_json::Value, name: &str) -> Option<Vec<f32>> {
                if node["name"] == name && node["actions"].as_array().is_some_and(|a| a.iter().any(|a| a == "click")) {
                    return serde_json::from_value(node["bounds"].clone()).ok();
                }
                node["children"].as_array()?.iter().find_map(|child| find(child, name))
            }
            let tree: serde_json::Value = serde_json::from_str(&self.rt.accessibility_json().to_string()).unwrap();
            let from = group.map_or(&tree, |g| within(&tree, g).unwrap_or_else(|| panic!("no group named {g:?}")));
            let at = find(from, name).unwrap_or_else(|| panic!("no control named {name:?}"));
            let (x, y) = (at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
            self.rt.pointer_down(x, y);
            self.rt.pointer_up(x, y);
            self.settle();
        }

        fn sent(&self) -> Vec<Cmd> {
            self.sent.try_iter().collect()
        }
    }

    #[test]
    fn picking_a_profile_sends_it_to_the_pump_only() {
        let mut ui = ui(Tab::Cooling);
        ui.click("Quiet");
        let sent = ui.sent();
        assert!(matches!(&sent[..], [Cmd::Cooling(Channel::Pump, c)] if c.profile == Profile::Quiet));
    }

    #[test]
    fn mouse_buttons_can_be_set_to_keys_with_others_held() {
        let mut ui = ui_with(Tab::Mouse, |s| demo_mouse(s, 0));
        let sent = |ui: &Ui| -> Vec<mouse::Change> {
            ui.sent().into_iter().flat_map(|c| if let Cmd::Buttons(changes) = c { changes } else { panic!("only buttons") }).collect()
        };
        assert!(!ui.rt.accessibility_json().to_string().contains("Held with it"), "the only left click stays");

        ui.click("DPI down");
        ui.click("Key");
        assert_eq!(sent(&ui), [], "nothing changes until a key is picked");
        ui.click("Ctrl");
        ui.click("Alt");
        let key = |modifiers| Action::Key { modifiers, key: 0 };
        assert_eq!(sent(&ui), [(false, 10, key(1)), (false, 10, key(5))]);

        ui.click("With G-Shift held");
        ui.click("Wheel press");
        ui.click("Off");
        assert_eq!(sent(&ui), [(true, 2, Action::Off)]);
    }

    #[test]
    fn keys_can_be_set_alone_and_with_fn() {
        let mut ui = ui_with(Tab::Keyboard, |s| demo_keyboard(s, 31, false));
        let sent = |ui: &Ui| -> Vec<keyboard::Change> {
            ui.sent().into_iter().flat_map(|c| if let Cmd::Keys(changes) = c { changes } else { panic!("only keys") }).collect()
        };
        ui.click("A key");
        ui.click("Ctrl");
        ui.click("Media");
        assert_eq!(sent(&ui), [(2, 47, Code(0x104))], "nothing else changes until a media key is picked");

        ui.click("With Fn held");
        ui.click("F1 key");
        ui.click("Same");
        ui.click("Mac/iOS");
        ui.click("Light key");
        ui.click("Off");
        assert_eq!(sent(&ui), [(3, 1, keyboard::SAME), (1, 15, keyboard::OFF)]);
    }

    #[test]
    fn the_keyboards_own_lighting_can_be_set_and_shown() {
        let mut ui = ui_with(Tab::Keyboard, |s| {
            demo_keyboard(s, 0, false);
            s.config.lights.insert("keyboard:0".into(), Light::default());
        });
        ui.click("Keyboard effect");
        ui.click("Spiral band");
        assert!(matches!(ui.sent()[..], [Cmd::Glow(Glow { effect: 3, brightness: 191, .. }, true)]));
        ui.click("Use this instead");
        assert!(matches!(ui.sent()[..], [Cmd::Release("keyboard")]));
        assert!(!ui.rt.state.config.lights.contains_key("keyboard:0"));
    }

    #[test]
    fn opening_the_mouse_page_reads_its_buttons() {
        let mut ui = ui(Tab::Cooling);
        ui.click("Mouse");
        assert!(matches!(&ui.sent()[..], [Cmd::ReadButtons]));
    }

    #[test]
    fn motherboard_fans_can_be_taken_over_and_given_back() {
        let mut ui = ui(Tab::Cooling);
        ui.click_in("System Fan 1 profile", "High");
        assert!(matches!(&ui.sent()[..], [Cmd::BoardFan(3, Some(c))] if c.profile == Profile::Performance));
        ui.click_in("System Fan 1 profile", "BIOS");
        assert!(matches!(&ui.sent()[..], [Cmd::BoardFan(3, None)]));
        assert!(!ui.rt.state.config.board.contains_key(&3));
    }

    #[test]
    fn motherboard_fans_that_cannot_be_controlled_offer_no_controls() {
        let ui = ui_with(Tab::Cooling, |s| s.snap.board_controllable = false);
        let shown = ui.rt.accessibility_json().to_string();
        assert!(shown.contains("System Fan 1") && !shown.contains("System Fan 1 profile"));
    }

    #[test]
    fn the_startup_switch_turns_on_and_off() {
        let mut ui = ui(Tab::Cooling);
        ui.click(STARTUP);
        assert!(ui.rt.state.autostart && autostart::enabled() && ui.rt.state.notice.is_none());
        ui.click(STARTUP);
        assert!(!ui.rt.state.autostart && !autostart::enabled());
    }

    #[test]
    fn tabs_switch_pages() {
        let mut ui = ui(Tab::Cooling);
        ui.click("Lighting");
        assert!(ui.rt.state.tab == Tab::Lighting);
        ui.click("Display");
        assert!(ui.rt.state.tab == Tab::Display);
        assert!(ui.sent().is_empty(), "looking around changes nothing");
    }

    #[test]
    fn an_effect_reaches_every_zone_or_just_the_chosen_one() {
        let mut ui = ui(Tab::Lighting);
        let effect = |ui: &mut Ui, name| {
            ui.click("Effect");
            ui.click(name);
            ui.sent()
                .into_iter()
                .map(|cmd| match cmd {
                    Cmd::Light(id, light) => (id, light.effect),
                    _ => panic!("only lights should change"),
                })
                .collect::<Vec<_>>()
        };
        let all = effect(&mut ui, "Breathing");
        assert_eq!(all.len(), 10);
        assert!(all.iter().all(|(_, e)| e == "org.conjurergb.breathing"));

        ui.click("Fan group 1");
        assert_eq!(effect(&mut ui, "Rainbow"), [("controller:0".to_owned(), "org.conjurergb.rainbow".to_owned())]);
    }

    #[test]
    fn a_motherboard_header_can_be_told_its_leds() {
        let mut ui = ui(Tab::Lighting);
        let shown = |ui: &Ui| ui.rt.accessibility_json().to_string().contains("\"LEDs\"");
        assert!(!shown(&ui), "not for all zones at once");
        ui.click("Fan group 1");
        assert!(!shown(&ui), "the controller knows its own");
        ui.click("ARGB fan header");
        assert!(shown(&ui));
        ui.rt.state.set_header_leds(3, 36, true);
        assert!(matches!(&ui.sent()[..], [Cmd::HeaderLeds(3, 36)]));
        assert_eq!(ui.rt.state.config.leds_on_header(3), 36);
    }

    #[test]
    fn an_effects_own_settings_can_be_changed() {
        let mut ui = ui(Tab::Lighting);
        let last = |ui: &Ui| match ui.sent().pop() {
            Some(Cmd::Light(_, light)) => light,
            _ => panic!("a light should change"),
        };
        ui.click("Effect");
        ui.click("Wave");
        last(&ui);
        let wave = ui.rt.state.effects.get("org.conjurergb.wave").unwrap().document.parameters.clone();
        ui.click("Add color");
        assert_eq!(last(&ui).colors(&wave[0]).len(), 3);
        ui.click("Colors 1");
        ui.click("Remove color");
        assert_eq!(last(&ui).colors(&wave[0]).len(), 2);
        ui.click("Direction");
        ui.click("Left");
        assert_eq!(last(&ui).value(&wave[1]), Value::Text("left".into()));
        ui.click("Fast");
        assert_eq!(last(&ui).speed, 3);
    }

    #[test]
    fn display_controls_send_screen_style_and_rotation() {
        let mut ui = ui(Tab::Display);
        ui.click("GPU");
        assert!(matches!(&ui.sent()[..], [Cmd::Style(sources, _)] if *sources == [Source::Cpu, Source::Coolant]));
        ui.click("180°");
        assert!(matches!(&ui.sent()[..], [Cmd::Panel(Panel { rotation: 2, brightness: 80 })]));
        ui.click("Built-in");
        assert!(matches!(&ui.sent()[..], [Cmd::Screen(Screen::BuiltIn)]));
    }

    #[test]
    fn only_pictures_can_be_dropped() {
        let mut s = State::new(Config::default(), Library::built_in());
        s.set_media(&["notes.txt".into()]);
        assert!(s.config.screen.is_none() && s.notice.is_some());
        s.set_media(&["notes.txt".into(), "Cat.GIF".into()]);
        assert_eq!(s.config.screen, Some(Screen::Media("Cat.GIF".into())));
    }
}

/// Sample data for snapshots and tests, which never touch the devices.
pub fn demo(s: &mut State) {
    use crate::hw::kraken::Status;
    use crate::lcd::{Reading, temperatures};
    use crate::worker::Zone;
    let zone = |id: &str, name: &str, detail: &str| Zone { id: id.into(), name: name.into(), detail: detail.into() };
    let readings = [("CPU", 54.0), ("GPU", 47.0), ("Coolant", 33.4)].map(|(label, c)| Reading { label, celsius: Some(c) });
    s.receive(Snapshot {
        status: Some(Status { coolant: 33.4, pump_rpm: 2547, pump_duty: 80, fan_rpm: 722, fan_duty: 30 }),
        cpu: Some(54.0),
        gpu: Some(47.0),
        panel: Some(Panel { brightness: 80, rotation: 0 }),
        board: Some(vec![
            Fan { id: 3, name: "System Fan 1".into(), rpm: 912, duty: Some(50) },
            Fan { id: 4, name: "System Fan 2".into(), rpm: 655, duty: Some(35) },
        ]),
        board_controllable: true,
        zones: vec![
            zone("kraken:0", "Pump ring", "Kraken Elite"),
            zone("kraken:1", "Radiator fans", "F360 RGB Core"),
            zone("controller:0", "Fan group 1", "F120 RGB"),
            zone("controller:1", "Fan group 2", "F140 RGB Core"),
            zone("gpu:0", "Graphics card", "Gigabyte RX 9070 XT"),
            zone("board:0", "ARGB header 1", "JARGB_V2_1"),
            zone("board:3", "ARGB fan header", "JAF_1"),
            zone("headset:0", "Headset", "Alienware AW520H"),
            zone("mouse:0", "Mouse", "Logitech G502 X PLUS"),
            zone("keyboard:0", "Keyboard", keyboard::MODEL),
        ],
        preview: Some(Arc::new(temperatures(&readings, s.config.accent))),
        ..Snapshot::default()
    });
    s.config.pump = Some(Cooling::new(Channel::Pump));
    s.config.fan = Some(Cooling { profile: Profile::Custom, ..Cooling::new(Channel::Fan) });
    s.config.board.insert(4, Cooling { profile: Profile::Fixed, fixed: 35, ..Cooling::new(Channel::Fan) });
    s.config.lights.insert("kraken:0".into(), Light::default());
    s.config.lights.insert("controller:0".into(), Light::one_color([0, 213, 255]));
    s.config.screen = Some(Screen::Temperatures);
    s.sync_picker();
}

/// A mouse with one of its buttons chosen, on top of `demo`.
pub fn demo_mouse(s: &mut State, button: usize) {
    use Action::{Key, Media, Mouse, Off, Special};
    let buttons = [
        ("Left button", LEFT_CLICK, Off),
        ("Right button", Mouse(2), Off),
        ("Wheel press", Mouse(4), Media(0xcd)),
        ("Side back", Key { modifiers: 3, key: 0x06 }, Off),
        ("Thumb button", Special(mouse::SHIFT), Off),
        ("Side forward", Mouse(16), Off),
        ("Wheel left", Special(1), Off),
        ("Wheel right", Special(2), Off),
        ("Behind the wheel", Action::Other([0, 2, 0, 0]), Off),
        ("DPI up", Special(3), Off),
        ("DPI down", Off, Off),
    ];
    let buttons = buttons.map(|(name, alone, shifted)| (name.to_owned(), [alone, shifted])).to_vec();
    s.snap.mouse = Some(("G502 X PLUS", Some(Buttons { buttons, has_shift: true, restorable: true })));
    s.button = button;
}

/// A keyboard with one of its keys chosen, on top of `demo`.
pub fn demo_keyboard(s: &mut State, key: usize, with_fn: bool) {
    let base: [u16; 84] = [
        0x29, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x4c, 0x7821, //
        0x35, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e, 0x2a, 0x4b, //
        0x2b, 0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30, 0x31, 0x4e, //
        0x506, 0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x28, 0x4a, //
        0xe1, 0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xe5, 0x52, 0x4d, //
        0xe0, 0xe3, 0xe2, 0x2c, 0xe6, 0x5223, 0xe4, 0x50, 0x51, 0x4f,
    ];
    let mut held = vec![keyboard::SAME; base.len()];
    for (at, code) in [0xbe, 0xbd, 0x7e06, 0x7e07, 0x7828, 0x7827, 0xac, 0xae, 0xab, 0xa8, 0xaa, 0xa9].into_iter().enumerate() {
        held[at + 1] = Code(code);
    }
    let base = base.map(Code).to_vec();
    s.snap.keyboard = Some(keyboard::Seen {
        firmware: "1.1.1".into(),
        codes: vec![base.clone(), held.clone(), base, held],
        windows: true,
        restorable: true,
        glow: Glow { effect: 2, brightness: 191, speed: 191, color: [180, 200] },
        playing: true,
        each_key: true,
    });
    s.glow = hsv(Glow { color: [180, 200], ..Glow::default() }.rgb());
    (s.key, s.with_fn) = (key, with_fn);
}

/// A motherboard header with a moving effect, on top of `demo`.
pub fn demo_header(s: &mut State) {
    s.zone = Some("board:0".into());
    s.config.header_leds.insert(0, 36);
    s.edit_light(false, |l| l.pick("org.conjurergb.rainbow"));
    s.sync_picker();
}

fn is_picture(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| PICTURES.contains(&e.to_ascii_lowercase().as_str()))
}
