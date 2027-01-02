//! Fan, pump, lighting and LCD control for the NZXT Kraken Elite and NZXT RGB Controller.
//!
//! `nos-control` opens the window; `--background` starts in the tray with saved settings applied;
//! `status` prints the current readings and `--version` the version.

mod autostart;
mod config;
mod effects;
mod hw;
mod lcd;
mod stage;
mod ui;
mod worker;

use rune::{App, AppSpec, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use config::Config;
use effects::Library;
use ui::{State, Tab};

const APP_ID: &str = "local.nos_control";

fn spec() -> AppSpec<State> {
    AppSpec {
        min_size: Some((900.0, 600.0)),
        scenes: &[
            ("cooling", ui::demo),
            ("no-board", |s| {
                ui::demo(s);
                s.snap.board = None;
            }),
            ("lighting", |s| {
                ui::demo(s);
                s.tab = Tab::Lighting;
            }),
            ("effects", |s| {
                ui::demo(s);
                s.tab = Tab::Lighting;
                s.open = Some(ui::EFFECT.into());
            }),
            ("effect-settings", |s| {
                ui::demo(s);
                s.tab = Tab::Lighting;
                s.config.lights.values_mut().for_each(|l| l.pick("org.conjurergb.wave"));
                s.sync_picker();
            }),
            ("header", |s| {
                ui::demo(s);
                s.tab = Tab::Lighting;
                ui::demo_header(s);
            }),
            ("mouse", |s| {
                ui::demo(s);
                s.tab = Tab::Mouse;
                ui::demo_mouse(s, 3);
            }),
            ("mouse-key", |s| {
                ui::demo(s);
                s.tab = Tab::Mouse;
                ui::demo_mouse(s, 4);
                s.open = Some(ui::ACTION.into());
            }),
            ("keyboard", |s| {
                ui::demo(s);
                s.tab = Tab::Keyboard;
                ui::demo_keyboard(s, 46, false);
            }),
            ("keyboard-fn", |s| {
                ui::demo(s);
                s.tab = Tab::Keyboard;
                ui::demo_keyboard(s, 3, true);
            }),
            ("display", |s| {
                ui::demo(s);
                s.tab = Tab::Display;
            }),
        ],
        ..AppSpec::new("NOS Control", (1040.0, 720.0), || State::new(Config::default(), Library::built_in()), ui::view)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => run(false),
        ["--background"] => run(true),
        ["status"] => status(),
        ["--version"] => println!("NOS Control {}", env!("CARGO_PKG_VERSION")),
        // Rune's own headless tools (`--snap`, `--tree`, ...) never touch the devices.
        _ if cfg!(debug_assertions) && args[0].starts_with("--") => rune::run(spec()),
        _ => {
            eprintln!("usage: nos-control [--background | status | --version]");
            std::process::exit(2);
        }
    }
}

fn run(background: bool) {
    if !rune::single_instance(APP_ID) {
        return; // The running one comes forward instead.
    }
    let mut app = App::new(spec()).app_id(APP_ID).args([]);
    let handle = app.handle();

    let (config, problem) = match Config::load() {
        Ok(config) => (config, None),
        Err(e) => (Config::default(), Some(format!("Saved settings could not be read, so changes won't be saved: {e}"))),
    };
    let (effects, unusable) = Config::effects_dir().map_or_else(|_| (Library::built_in(), Vec::new()), |dir| Library::load(&dir));
    let notice = problem.clone().into_iter().chain(unusable).collect::<Vec<_>>().join(" ");
    let updates = handle.clone();
    let commands = worker::start(config.clone(), effects.clone(), Box::new(move |snap| updates.update(move |s, _| s.receive(snap))));
    let devices = commands.clone();
    app = app.init(move || {
        let mut state = State::new(config, effects);
        state.can_save = problem.is_none();
        state.notice = (!notice.is_empty()).then_some(notice);
        state.worker = Some(commands);
        state.autostart = autostart::enabled();
        state
    });

    let menu = vec![TrayItem::action("open", "Open"), TrayItem::Separator, TrayItem::action("quit", "Quit")];
    let tray = TraySpec::new(APP_ID, "NOS Control", tray_icon()).tooltip("NOS Control").menu(menu);
    let tray = Tray::new(tray, move |event| match event {
        TrayEvent::Activate { token: Some(token) } => handle.activate(token),
        TrayEvent::Activate { token: None } => handle.open(),
        TrayEvent::Menu(id) if id == "open" => handle.open(),
        TrayEvent::Menu(id) if id == "quit" => handle.quit(),
        _ => {}
    });
    match &tray {
        // With a tray icon to come back from, closing the window keeps the display updating.
        Ok(_) => {
            app = app.keep_running().release_gpu_when_closed();
            if background {
                app = app.windowless();
            }
        }
        Err(e) => eprintln!("nos-control: no tray icon, so closing the window quits: {e}"),
    }
    app.run();
    drop(tray);
    // Gives the mouse its own lighting back, unless a device is stuck.
    let (done, wait) = std::sync::mpsc::channel();
    if devices.send(worker::Cmd::Quit(done)).is_ok() {
        let _ = wait.recv_timeout(std::time::Duration::from_secs(2));
    }
}

/// A white fan-like ring with a hub.
fn tray_icon() -> TrayIcon {
    const SIZE: u32 = 44;
    let centre = (SIZE as f32 - 1.0) / 2.0;
    let pixels = (0..SIZE * SIZE)
        .flat_map(|i| {
            let d = ((i % SIZE) as f32 - centre).hypot((i / SIZE) as f32 - centre);
            let alpha = (3.0 - (d - 16.0).abs()).clamp(0.0, 1.0).max((6.5 - d).clamp(0.0, 1.0));
            [240, 240, 240, (alpha * 255.0) as u8]
        })
        .collect();
    TrayIcon::rgba(SIZE, SIZE, pixels)
}

fn status() {
    let sensors = hw::sensors::Sensors::detect();
    let show = |label: &str, value: Option<f32>| println!("{label:<9}{}", value.map_or("–".into(), |c| format!("{c:.1} °C")));
    show("CPU", sensors.cpu());
    show("GPU", sensors.gpu());
    if let Some(mut board) = hw::board::Board::detect() {
        for fan in board.fans(|_| false) {
            println!("{}: {} rpm{}", fan.name, fan.rpm, fan.duty.map_or(String::new(), |d| format!(" ({d}%)")));
        }
    }
    match hw::kraken::Kraken::open().and_then(|k| k.map(|mut k| k.status()).transpose()) {
        Ok(Some(s)) => {
            show("Coolant", Some(s.coolant));
            println!("Pump     {} rpm ({}%)\nFans     {} rpm ({}%)", s.pump_rpm, s.pump_duty, s.fan_rpm, s.fan_duty);
        }
        Ok(None) => println!("No Kraken Elite found"),
        Err(e) => {
            eprintln!("Kraken: {e}");
            std::process::exit(1);
        }
    }
}
