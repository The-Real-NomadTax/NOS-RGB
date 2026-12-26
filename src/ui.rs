//! The window: live readings on top, then cooling, lighting and display settings.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;

use rune::{Color, Cursor, Cx, El, FileDialogOptions, Pixels, ScrollSpec, Tx, col, el, hex, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ColorPicker, Hsv, Kit, LineChart, PaletteSeed, SegmentedControl,
    Select, SelectAppearance, Slider, Switch,
};

use crate::autostart;
use crate::config::{BOARD_FULL, BOARD_POINTS, Config, Cooling, POINTS, Profile, Screen, Source};
use crate::hw::board::Fan;
use crate::hw::kraken::{Channel, Panel};
use crate::hw::lights::{Effect, Light, Rgb};
use crate::worker::{Cmd, Snapshot};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Cooling,
    Lighting,
    Display,
}

const TABS: [(Tab, &str); 3] = [(Tab::Cooling, "Cooling"), (Tab::Lighting, "Lighting"), (Tab::Display, "Display")];
const STARTUP: &str = "Open in tray on startup";
const SPEEDS: [&str; 5] = ["Slowest", "Slow", "Normal", "Fast", "Fastest"];
const PICTURES: [&str; 6] = ["gif", "png", "jpg", "jpeg", "webp", "bmp"];
const PALETTE: [&str; 9] =
    ["#ff0000", "#ff6a00", "#ffd000", "#00ff40", "#00d5ff", "#0050ff", "#7c3aed", "#ff00a0", "#ffffff"];

pub struct State {
    pub config: Config,
    /// False when the saved settings couldn't be read, so they are never overwritten.
    pub can_save: bool,
    pub worker: Option<Sender<Cmd>>,
    pub snap: Snapshot,
    pub tab: Tab,
    /// The lighting zone being edited; `None` edits all of them together.
    zone: Option<String>,
    color: usize,
    pub effects_open: bool,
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
    pub fn new(config: Config) -> State {
        let mut state = State {
            accent: hsv(config.accent),
            config,
            can_save: true,
            worker: None,
            snap: Snapshot::default(),
            tab: Tab::Cooling,
            zone: None,
            color: 0,
            effects_open: false,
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

    fn light(&self) -> Light {
        self.targets().iter().find_map(|id| self.config.lights.get(id)).cloned().unwrap_or_default()
    }

    fn edit_light(&mut self, done: bool, edit: impl FnOnce(&mut Light)) {
        let mut light = self.light();
        edit(&mut light);
        light.normalize();
        self.color = self.color.min(light.colors.len() - 1);
        for id in self.targets() {
            self.send(Cmd::Light(id.clone(), light.clone()));
            self.config.lights.insert(id, light.clone());
        }
        if done {
            self.save();
        }
    }

    fn sync_picker(&mut self) {
        let light = self.light();
        self.color = self.color.min(light.colors.len().saturating_sub(1));
        if let Some(rgb) = light.colors.get(self.color) {
            self.picked = hsv(*rgb);
        }
    }

    fn pick_color(&mut self, color: Hsv, done: bool) {
        self.picked = color;
        let i = self.color;
        self.edit_light(done, |light| light.colors[i] = color.to_srgb8());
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

pub fn kit() -> Kit {
    let c = |s| hex(s).expect("valid color");
    Kit::from_palette(PaletteSeed { bg: c("#0d0d12"), fg: c("#f2f2f7"), accent: c("#8b5cf6") })
}

pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let k = kit();
    let mut layer = Vec::new();

    let page = match s.tab {
        Tab::Cooling => cooling_page(s, &k),
        Tab::Lighting => lighting_page(s, &k, &mut layer),
        Tab::Display => display_page(s, &k),
    };
    let nav = SegmentedControl::new(&TABS.map(|t| t.1), TABS.iter().position(|t| t.0 == s.tab))
        .key("tabs")
        .label("Section")
        .as_tabs()
        .on_pick(|s: &mut State, i, _| {
            s.tab = TABS[i].0;
            s.effects_open = false;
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
        .child(text(label).font(k.ty.ui).color(k.c.text_muted).w(92.0))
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
        let mut dot = el().size(12.0, 12.0).radius(6.0).border(1.0, k.c.border_strong);
        if let Some(rgb) = light.filter(|l| l.effect.colors().1 > 0).and_then(|l| l.colors.first()) {
            dot = dot.fill(swatch(*rgb));
        }
        zones = zones.child(
            row().key(format!("zone-{i}")).role("radio").checked(chosen).label(name.clone()).focusable(true)
                .w_full().px(10.0).py(8.0).gap(10.0).items_center().radius(8.0).cursor(Cursor::Pointer)
                .fill(if chosen { k.c.layer_03 } else { k.c.layer_01 })
                .hover(k.c.hover)
                .on_press(move |s: &mut State| {
                    s.zone = id.clone();
                    s.color = 0;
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

    if let Some(problem) = &s.snap.headers_error {
        zones = zones.child(note(problem.as_str(), k));
    }

    let light = s.light();
    let effect = light.effect;
    let effects = Select::new("effect", &Effect::ALL.map(Effect::name))
        .label("Effect")
        .appearance(SelectAppearance::Field)
        .width(200.0)
        .menu_width(200.0)
        .max_height(430.0)
        .current(Some(effect.name()))
        .open(s.effects_open)
        .on_toggle(|s: &mut State| s.effects_open = !s.effects_open)
        .on_close(|s: &mut State| s.effects_open = false)
        .on_choose(|s: &mut State, name: &str, _| {
            s.effects_open = false;
            if let Some(effect) = Effect::ALL.into_iter().find(|e| e.name() == name) {
                s.edit_light(true, |l| l.effect = effect);
                s.sync_picker();
            }
        })
        .build(k, layer);
    let mut editor = card("editor", k).grow(1.0).min_w(0.0).child(setting("Effect", effects, k));

    let (min, max) = effect.colors();
    if max > 0 {
        if max > 1 {
            let mut colors = row().gap(8.0).items_center();
            for (i, rgb) in light.colors.iter().enumerate() {
                let chosen = i == s.color;
                colors = colors.child(
                    el().key(format!("color-{i}")).role("radio").checked(chosen).label(format!("Color {}", i + 1))
                        .focusable(true).size(26.0, 26.0).radius(13.0).fill(swatch(*rgb)).cursor(Cursor::Pointer)
                        .border(if chosen { 3.0 } else { 1.0 }, if chosen { k.c.text_base } else { k.c.border_strong })
                        .on_press(move |s: &mut State| {
                            s.color = i;
                            s.sync_picker();
                        }),
                );
            }
            if light.colors.len() < max {
                colors = colors.child(
                    Button::new("Add").variant(ButtonVariant::Ghost).on_press(|s: &mut State| {
                        let copy = s.picked.to_srgb8();
                        s.edit_light(true, |l| l.colors.push(copy));
                        s.color = s.light().colors.len() - 1;
                    }).build(k).key("color-add"),
                );
            }
            if light.colors.len() > min {
                colors = colors.child(
                    Button::new("Remove").variant(ButtonVariant::Ghost).on_press(|s: &mut State| {
                        let i = s.color;
                        s.edit_light(true, |l| {
                            l.colors.remove(i);
                        });
                        s.sync_picker();
                    }).build(k).key("color-remove"),
                );
            }
            editor = editor.child(setting("Colors", colors, k));
        }
        editor = editor.child(setting("Color", picker(s.picked, State::pick_color, k), k));
    }
    if effect.animated() {
        let speed = usize::from(light.speed.min(4));
        let speeds = SegmentedControl::new(&SPEEDS, Some(speed)).key("speed").label("Speed").fit()
            .on_pick(|s: &mut State, i, _| s.edit_light(true, |l| l.speed = i as u8))
            .build(k);
        editor = editor.child(setting("Speed", speeds, k));
    }
    if effect.directional() {
        let reverse = Switch::new(light.reverse).key("reverse").label("Reverse direction").hide_label()
            .on_toggle(|s: &mut State| s.edit_light(true, |l| l.reverse = !l.reverse))
            .build(k);
        editor = editor.child(setting("Reverse", reverse, k));
    }
    if s.targets().iter().any(|id| id.starts_with("board")) && effect.animated() {
        editor = editor.child(note("Motherboard headers have effects of their own, so they show the closest match.", k));
    }
    if s.targets().iter().all(|id| !s.config.lights.contains_key(id)) {
        editor = editor.child(note("Not set from here yet. Your first change takes over from the current lighting.", k));
    }
    row().key("lighting").w_full().gap(16.0).child(zones).child(editor)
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
        let mut state = State::new(Config::default());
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
        // Rune keeps startup entries in memory while testing; only an empty lock file is written.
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
        assert_eq!(all.len(), 6);
        assert!(all.iter().all(|(_, e)| *e == Effect::Breathing));

        ui.click("Fan group 1");
        assert_eq!(effect(&mut ui, "Rainbow flow"), [("controller:0".to_owned(), Effect::RainbowFlow)]);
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
        let mut s = State::new(Config::default());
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
            zone("board:0", "ARGB header 1", "JARGB_V2_1"),
            zone("board:3", "ARGB fan header", "JAF_1"),
        ],
        preview: Some(Arc::new(temperatures(&readings, s.config.accent))),
        ..Snapshot::default()
    });
    s.config.pump = Some(Cooling::new(Channel::Pump));
    s.config.fan = Some(Cooling { profile: Profile::Custom, ..Cooling::new(Channel::Fan) });
    s.config.board.insert(4, Cooling { profile: Profile::Fixed, fixed: 35, ..Cooling::new(Channel::Fan) });
    s.config.lights.insert("kraken:0".into(), Light::default());
    s.config.lights.insert("controller:0".into(), Light { colors: vec![[0, 213, 255]], ..Light::default() });
    s.config.screen = Some(Screen::Temperatures);
    s.sync_picker();
}

fn is_picture(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| PICTURES.contains(&e.to_ascii_lowercase().as_str()))
}
