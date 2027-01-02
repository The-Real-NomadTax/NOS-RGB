//! Checks against the real devices. They change speeds, lights and the LCD, so they only run when
//! asked: `cargo test live -- --ignored --nocapture`.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use image::{Rgba, RgbaImage};

use super::board::{Board, Fan};
use super::gpu::{self, Gpu};
use super::headset::{self, Headset};
use super::hid::Hid;
use super::keyboard::{self, Code, Keyboard};
use super::kraken::{Asset, Channel, Kraken, LCD, VID, asset_kib};
use super::lights::{Accessory, Nzxt, accessories};
use super::mouse::{Action, Mouse};
use super::mystic::{HEADERS, Mystic, strip};
use crate::config::{Config, Cooling};
use crate::effects::{Library, Light, Rgb, Show};
use crate::lcd::{self, Reading};
use crate::stage::{Driver, Layout, Stage};

#[test]
#[ignore = "changes real hardware"]
fn live_kraken() {
    let mut k = Kraken::open().unwrap().expect("Kraken connected");
    let before = k.status().unwrap();
    println!("before {before:?}, panel {:?}, lights {:?}", k.panel().unwrap(), k.accessories().unwrap());

    let fixed = |duty| {
        let mut c = [duty; 40];
        c[39] = 100;
        c
    };
    k.set_curve(Channel::Fan, &fixed(75)).unwrap();
    k.set_curve(Channel::Pump, &fixed(100)).unwrap();
    sleep(Duration::from_secs(6));
    let fast = k.status().unwrap();
    println!("fast   {fast:?}");
    k.set_curve(Channel::Fan, &fixed(35)).unwrap();
    k.set_curve(Channel::Pump, &fixed(60)).unwrap();
    sleep(Duration::from_secs(8));
    let slow = k.status().unwrap();
    println!("slow   {slow:?}");

    // Leave the fans on the app's balanced curve and the pump as it was.
    k.set_curve(Channel::Fan, &Cooling::new(Channel::Fan).curve(Channel::Fan)).unwrap();
    k.set_curve(Channel::Pump, &fixed(before.pump_duty)).unwrap();

    assert_eq!((fast.fan_duty, fast.pump_duty), (75, 100));
    assert_eq!((slow.fan_duty, slow.pump_duty), (35, 60));
    assert!(fast.fan_rpm > slow.fan_rpm + 200, "fan follows its duty");
    assert!(fast.pump_rpm > slow.pump_rpm + 200, "pump follows its duty");
}

#[test]
#[ignore = "changes real hardware"]
fn live_lcd() {
    let mut k = Kraken::open().unwrap().expect("Kraken connected");
    let panel = k.panel().unwrap();
    let dimmer = super::kraken::Panel { brightness: 60, ..panel };
    k.set_panel(dimmer).unwrap();
    sleep(Duration::from_millis(300));
    assert_eq!(k.panel().unwrap(), dimmer);
    k.set_panel(panel).unwrap();
    sleep(Duration::from_millis(300));
    assert_eq!(k.panel().unwrap(), panel);

    k.clear_assets().unwrap();
    let mut size = 0;
    for i in 0..4u8 {
        let readings = [Reading { label: "CPU", celsius: Some(50.0 + f32::from(i)) }];
        let data = lcd::raw(&lcd::temperatures(&readings, [124, 58, 237]));
        size = asset_kib(data.len());
        let start = usize::from(i % 2) * size;
        let t = std::time::Instant::now();
        k.show_asset(Asset::Rgba, &data, i % 2, start as u16).unwrap();
        println!("frame {i}: {size} KiB in {:?}", t.elapsed());
        sleep(Duration::from_millis(700));
    }
    assert!(size > 1600);

    let path = std::env::temp_dir().join(format!("nos-control-live-{}.gif", std::process::id()));
    let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
    for i in 0..24u32 {
        let img = RgbaImage::from_fn(320, 320, |x, _| if (x + i * 14) % 336 < 60 { Rgba([255, 60, 160, 255]) } else { Rgba([10, 10, 40, 255]) });
        let delay = image::Delay::from_numer_denom_ms(50, 1);
        encoder.encode_frame(image::Frame::from_parts(img, 0, 0, delay)).unwrap();
    }
    drop(encoder);
    let media = lcd::load(&path, panel.rotation);
    std::fs::remove_file(&path).unwrap();
    let Ok(lcd::Media::Animation { gif, preview }) = media else { panic!("expected an animation") };
    assert_eq!(preview.width(), LCD);
    let t = std::time::Instant::now();
    k.clear_assets().unwrap();
    k.show_asset(Asset::Gif, &gif, 0, 0).unwrap();
    println!("gif: {} KiB in {:?}", gif.len() / 1024, t.elapsed());
    sleep(Duration::from_secs(5));
    k.status().expect("the cooler still answers while a GIF plays");
    k.clear_assets().unwrap();
}

/// A driver that counts its frames.
struct Counted<D>(D, Arc<AtomicUsize>);

impl<D: Driver> Driver for Counted<D> {
    fn set(&mut self, light: u8, colors: &[Rgb], moving: bool) -> io::Result<()> {
        self.0.set(light, colors, moving)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.flush()
    }

    fn pause(&self) -> Duration {
        self.0.pause()
    }

    fn keeps(&self, colors: &[Rgb]) -> bool {
        self.0.keeps(colors)
    }

    fn settled(&self) -> bool {
        self.0.settled()
    }

    fn release(&mut self) {
        self.0.release();
    }
}

/// Ends on the mouse's own lighting.
#[test]
#[ignore = "changes real hardware"]
fn live_mouse_lights() {
    let mouse = Mouse::open(None).unwrap().expect("a G502 that is awake");
    let lights = mouse.lights().unwrap().expect("it has lights");
    let places = lights.places();
    println!("{} with {} LEDs", mouse.model, places.len());
    let n = Arc::new(AtomicUsize::new(0));
    let stage = Stage::start(Counted(lights, n.clone()), vec![Layout { light: 0, leds: places }], |e| panic!("lost: {e}"));
    let library = Library::built_in();
    let play = |light: Light, seconds: u64| {
        n.store(0, Ordering::Relaxed);
        stage.play(0, Show::new(library.get(&light.effect).unwrap(), &light).unwrap());
        sleep(Duration::from_secs(seconds));
        let rate = n.load(Ordering::Relaxed) as f64 / seconds as f64;
        println!("{}: {rate:.1} frames a second", light.effect);
        rate
    };
    for rgb in [[255, 0, 0], [0, 255, 0], [0, 0, 255]] {
        play(Light::one_color(rgb), 2);
    }
    for effect in ["org.conjurergb.rainbow", "org.conjurergb.comet"] {
        assert!(play(Light { effect: effect.into(), values: Default::default(), speed: 2 }, 6) > 8.0);
    }
    stage.quit();
}

/// Sets the last button to Calculator and back, by way of the copy the app keeps.
#[test]
#[ignore = "writes to the mouse's memory"]
fn live_mouse_buttons() {
    let mut mouse = Mouse::open(Config::mouse_dir().ok()).unwrap().expect("a G502 that is awake");
    let before = mouse.buttons().unwrap().expect("it stores its buttons");
    for (name, [alone, shifted]) in &before.buttons {
        println!("{name}: {} / {}", alone.name(), shifted.name());
    }
    assert!(!before.restorable, "its buttons were changed before, and this test would lose that");
    let last = before.buttons.len() - 1;
    let changed = mouse.assign(&[(false, last, Action::Media(0x192))]).unwrap().unwrap();
    let read = mouse.buttons().unwrap().unwrap();
    let restored = mouse.restore().unwrap().unwrap();
    assert_eq!((read.buttons[last].1[0], read.restorable), (Action::Media(0x192), true));
    assert_eq!(changed, read);
    assert_eq!(restored, before);
    assert_eq!(mouse.buttons().unwrap().unwrap(), before);
}

/// Ends on the keyboard's own lighting.
#[test]
#[ignore = "changes real hardware"]
fn live_keyboard_lights() {
    let mut keyboard = Keyboard::open(Config::keyboard_dir().ok()).unwrap().expect("a K2 Max on its cable");
    let before = keyboard.look().unwrap();
    println!("firmware {}, {:?}", before.firmware, before.glow);
    assert!(!before.playing);
    let n = Arc::new(AtomicUsize::new(0));
    let layout = Layout { light: 0, leds: keyboard::places() };
    let stage = Stage::start(Counted(keyboard.lights().expect("firmware 1.1"), n.clone()), vec![layout], |e| panic!("lost: {e}"));
    let library = Library::built_in();
    let play = |light: Light, seconds: u64| {
        n.store(0, Ordering::Relaxed);
        stage.play(0, Show::new(library.get(&light.effect).unwrap(), &light).unwrap());
        sleep(Duration::from_secs(seconds));
        let rate = n.load(Ordering::Relaxed) as f64 / seconds as f64;
        println!("{}: {rate:.1} frames a second", light.effect);
        rate
    };
    for rgb in [[255, 0, 0], [0, 255, 0], [0, 0, 255]] {
        play(Light::one_color(rgb), 2);
    }
    for effect in ["org.conjurergb.rainbow", "org.conjurergb.comet", "org.conjurergb.breathing"] {
        assert!(play(Light { effect: effect.into(), values: Default::default(), speed: 2 }, 5) > 15.0);
    }
    // Its own lighting can be changed meanwhile, and the app's goes on.
    let glow = keyboard::Glow { effect: 1, ..before.glow };
    keyboard.set_glow(glow, true).unwrap();
    let during = keyboard.look().unwrap();
    assert!(during.playing && during.glow == glow);
    sleep(Duration::from_secs(2));
    keyboard.set_glow(before.glow, true).unwrap();
    stage.quit();
    assert_eq!(keyboard.look().unwrap(), before);
}

/// Sets Fn and the last key to Calculator and back, by way of the copy the app keeps.
#[test]
#[ignore = "writes to the keyboard's memory"]
fn live_keyboard_keys() {
    let mut keyboard = Keyboard::open(Config::keyboard_dir().ok()).unwrap().expect("a K2 Max on its cable");
    let before = keyboard.look().unwrap();
    for (layer, codes) in before.codes.iter().enumerate() {
        println!("layer {layer}: {}", codes.iter().map(|c| c.short()).collect::<Vec<_>>().join(", "));
    }
    assert!(!before.restorable, "its keys were changed before, and this test would lose that");
    let (layer, last) = (keyboard::layer(before.windows, true), before.codes[0].len() - 1);
    let calculator = Code(0xb2);
    let changed = keyboard.assign(&[(layer, last, calculator)]).unwrap();
    let read = keyboard.look().unwrap();
    let restored = keyboard.restore().unwrap();
    assert_eq!((read.codes[layer][last], read.restorable), (calculator, true));
    assert_eq!(changed, read);
    assert_eq!(restored, before);
    assert_eq!(keyboard.look().unwrap(), before);
}

/// Plays effects on every light at once, watching that the cooler still answers. Ends on the saved
/// lighting.
#[test]
#[ignore = "changes real hardware"]
fn live_lights() {
    let mut k = Kraken::open().unwrap().expect("Kraken connected");
    let mut c = Hid::open(VID, 0x2021).unwrap().expect("controller connected");
    let layouts = |found: Vec<Option<Accessory>>| -> Vec<Layout> {
        println!("{:?}", found.iter().flatten().map(|a| (&a.name, a.leds.len())).collect::<Vec<_>>());
        (0..).zip(found).filter_map(|(light, a)| Some(Layout { light, leds: a?.leds })).collect()
    };
    let count = || Arc::new(AtomicUsize::new(0));
    let failed = |e| panic!("lost: {e}");
    let mut stages = Vec::new();
    let mut start = |name: &'static str, driver: Nzxt, found| {
        let n = count();
        stages.push((name, Stage::start(Counted(driver, n.clone()), layouts(found), failed), n));
    };
    start("kraken", k.lights().unwrap().unwrap(), k.accessories().unwrap());
    start("controller", Nzxt::open(VID, 0x2021).unwrap().unwrap(), accessories(&mut c).unwrap());
    if let Some(driver) = Gpu::open().unwrap() {
        let n = count();
        let layout = Layout { light: 0, leds: gpu::LEDS.to_vec() };
        stages.push(("gpu", Stage::start(Counted(driver, n.clone()), vec![layout], failed), n));
    }
    if let Some(driver) = Mystic::open().unwrap() {
        let n = count();
        let config = Config::load().unwrap();
        let layouts = (0..HEADERS.len() as u8).map(|light| Layout { light, leds: strip(config.leds_on_header(light)) }).collect();
        stages.push(("board", Stage::start(Counted(driver, n.clone()), layouts, failed), n));
    }

    if let Some(driver) = Headset::open().unwrap() {
        let n = count();
        let layout = Layout { light: 0, leds: headset::LEDS.to_vec() };
        stages.push(("headset", Stage::start(Counted(driver, n.clone()), vec![layout], failed), n));
    }

    let library = Library::built_in();
    let play = |device: &str, channel: u8, light: &Light| {
        if let (Some((_, stage, _)), Some(effect)) = (stages.iter().find(|s| s.0 == device), library.get(&light.effect)) {
            stage.play(channel, Show::new(effect, light).unwrap());
        }
    };
    let mut all = |light: Light, seconds: u64| {
        stages.iter().for_each(|s| s.2.store(0, Ordering::Relaxed));
        stages.iter().for_each(|s| (0..4).for_each(|channel| play(s.0, channel, &light)));
        let mut slowest = Duration::ZERO;
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(seconds) {
            let asked = Instant::now();
            k.status().expect("the cooler still answers");
            slowest = slowest.max(asked.elapsed());
            sleep(Duration::from_millis(250));
        }
        let rates: Vec<_> = stages.iter().map(|s| (s.0, s.2.load(Ordering::Relaxed) as f64 / seconds as f64)).collect();
        println!("{}: frames a second {rates:.1?}, slowest answer {slowest:?}", light.effect);
        rates
    };
    for rgb in [[255, 0, 0], [0, 255, 0], [0, 0, 255]] {
        all(Light::one_color(rgb), 2);
    }
    for (effect, speed) in [("org.conjurergb.rainbow", 2), ("org.conjurergb.comet", 2), ("org.conjurergb.fire", 2), ("org.conjurergb.gradient", 2)] {
        let rates = all(Light { effect: effect.into(), values: Default::default(), speed }, 6);
        if !effect.ends_with("gradient") {
            assert!(rates.iter().all(|r| r.1 > 5.0), "every device keeps up");
        }
    }
    all(Light::default(), 1);
    for (id, light) in Config::load().unwrap().lights {
        let (device, channel) = id.split_once(':').unwrap();
        play(device, channel.parse().unwrap(), &light);
    }
    sleep(Duration::from_secs(1));
}

/// Shows red, green, blue and then a rainbow on the headset, to check by eye. Ends on the saved color.
#[test]
#[ignore = "changes real hardware"]
fn live_headset() {
    let n = Arc::new(AtomicUsize::new(0));
    let driver = Headset::open().unwrap().expect("headset connected");
    let layout = Layout { light: 0, leds: headset::LEDS.to_vec() };
    let stage = Stage::start(Counted(driver, n.clone()), vec![layout], |e| panic!("lost: {e}"));
    let library = Library::built_in();
    let play = |light: &Light| stage.play(0, Show::new(library.get(&light.effect).unwrap(), light).unwrap());
    for (name, rgb) in [("red", [255, 0, 0]), ("green", [0, 255, 0]), ("blue", [0, 0, 255])] {
        println!("{name}");
        play(&Light::one_color(rgb));
        sleep(Duration::from_secs(3));
    }
    n.store(0, Ordering::Relaxed);
    play(&Light { effect: "org.conjurergb.rainbow".into(), values: Default::default(), speed: 2 });
    sleep(Duration::from_secs(8));
    let rate = n.load(Ordering::Relaxed) as f64 / 8.0;
    println!("rainbow: {rate:.1} changes a second");
    let saved = Config::load().unwrap().lights.remove("headset:0").unwrap_or_default();
    play(&saved);
    sleep(Duration::from_secs(1));
    assert!(rate > 5.0, "the headset keeps up");
}

#[test]
#[ignore = "changes real hardware"]
fn live_board() {
    let mut board = Board::detect().expect("the nct6687 driver is loaded; see motherboard-fans.sh");
    assert!(board.controllable(), "fan speeds are writable");
    let before = board.fans(|_| false);
    println!("before {before:?}");
    // Pump headers are left alone: slowing one down could starve a cooler.
    let ids: Vec<u8> = before.iter().filter(|f| f.duty.is_some() && !f.name.contains("Pump")).map(|f| f.id).collect();
    assert!(!ids.is_empty(), "a fan is turning");
    // If this test dies halfway, the driver's watchdog hands the fans back to the BIOS.
    let mut run = |target: u8| {
        ids.iter().for_each(|id| board.hold(*id, target, 1).unwrap());
        // The board eases fans toward a new speed by about 2% a second.
        for second in 0..45 {
            sleep(Duration::from_secs(1));
            board.keep_alive().unwrap();
            let fans = board.fans(|_| false);
            let there = |f: &Fan| !ids.contains(&f.id) || f.duty.is_some_and(|d| d.abs_diff(target) <= 2);
            if second % 5 == 0 {
                println!("{target}% after {second} s: {:?}", fans.iter().map(|f| (f.id, f.rpm, f.duty)).collect::<Vec<_>>());
            }
            if fans.iter().all(there) {
                sleep(Duration::from_secs(3)); // The blades catch up last.
                let fans = board.fans(|_| false);
                println!("{target}% reached after {second} s: {fans:?}");
                return fans;
            }
        }
        panic!("the fans never reached {target}%");
    };
    let (fast, slow) = (run(100), run(40));
    board.release_all().unwrap();
    let rpm = |fans: &[Fan], id| fans.iter().find(|f| f.id == id).map_or(0, |f| f.rpm);
    for id in ids {
        assert!(rpm(&fast, id) > rpm(&slow, id) + 100, "fan {id} follows its duty");
    }
}

#[test]
#[ignore = "changes real hardware"]
fn live_headers() {
    let open = || Mystic::open().expect("access; see motherboard-lights.sh").expect("Mystic Light connected");
    let before = open().rows();
    println!("before {:02x?}", &before[..HEADERS.len()]);
    let mut results = Vec::new();
    for color in [[255, 0, 0], [0, 255, 0], [0, 0, 255]] {
        let mut m = open();
        (0..HEADERS.len() as u8).for_each(|i| m.set(i, &[color], false).unwrap());
        m.flush().unwrap();
        sleep(Duration::from_secs(1));
        // Read back on a fresh connection, so this is the chip's answer and not our own copy.
        results.push((m.rows(), open().rows()));
    }

    // LED by LED: blocks of three in red, green and blue, then one white LED running along.
    const LEDS: usize = 30;
    let mut m = open();
    (0..HEADERS.len() as u8).for_each(|i| m.set(i, &blocks(LEDS), false).unwrap());
    let begun = Instant::now();
    m.flush().unwrap();
    println!("every header switched to separate colors in {:?}", begun.elapsed());
    sleep(Duration::from_secs(4));
    results.push((m.rows(), open().rows()));
    for lit in 0..LEDS {
        let mut dot = vec![[0; 3]; LEDS];
        dot[lit] = [255; 3];
        (0..HEADERS.len() as u8).for_each(|i| m.set(i, &dot, true).unwrap());
        let begun = Instant::now();
        m.flush().unwrap();
        let took = begun.elapsed();
        if lit % 10 == 0 {
            println!("one frame on all {} headers took {took:?}", HEADERS.len());
        }
        sleep(m.pause().saturating_sub(took));
    }
    // One header with separate LEDs isn't held up by the others, which change as one.
    let n = Arc::new(AtomicUsize::new(0));
    let layouts = (0..HEADERS.len() as u8).map(|light| Layout { light, leds: strip(if light == 2 { 8 } else { 1 }) }).collect();
    let stage = Stage::start(Counted(m, n.clone()), layouts, |e| panic!("lost: {e}"));
    let (library, aurora) = (Library::built_in(), Light { effect: "org.conjurergb.aurora".into(), values: Default::default(), speed: 4 });
    (0..HEADERS.len() as u8).for_each(|i| stage.play(i, Show::new(library.get(&aurora.effect).unwrap(), &aurora).unwrap()));
    sleep(Duration::from_secs(1));
    n.store(0, Ordering::Relaxed);
    sleep(Duration::from_secs(5));
    let rate = n.load(Ordering::Relaxed) as f64 / 5.0;
    println!("aurora on every header, one with separate LEDs: {rate} frames a second");
    drop(stage);
    sleep(Duration::from_millis(500)); // Its last frame.

    open().restore(&before).unwrap();
    assert_eq!(open().rows(), before, "left as it was");
    assert!(rate > 20.0, "about as smooth as the NZXT lights");
    for (sent, held) in results {
        // The chip keeps its own LED count for the lights it drives together, so only headers count.
        let (sent, held) = (&sent[..HEADERS.len()], &held[..HEADERS.len()]);
        println!("held {held:02x?}");
        assert_eq!(sent, held);
    }
}

/// Red, green and blue in turn, three LEDs each, so that even a small fan shows all of them.
fn blocks(leds: usize) -> Vec<Rgb> {
    (0..leds).map(|i| [[255, 0, 0], [0, 255, 0], [0, 0, 255]][i / 3 % 3]).collect()
}

/// The same white light going round every fan at once, to compare the motherboard's with NZXT's.
#[test]
#[ignore = "changes real hardware"]
fn live_compare_fans() {
    const SECONDS: u64 = 25;
    wait_for_the_app_to_quit();
    let config = Config::load().unwrap();
    let mut k = Kraken::open().unwrap().expect("Kraken connected");
    let mut c = Hid::open(VID, 0x2021).unwrap().expect("controller connected");
    // Light, number of LEDs, and how many of them go round once.
    let rings = |found: Vec<Option<Accessory>>| -> Vec<(u8, usize, usize)> {
        let found = (0..).zip(found).filter_map(|(light, a)| Some((light, a?)));
        found.map(|(light, a)| (light, a.leds.len(), if a.name.contains("Core") { 8 } else { a.leds.len() })).collect()
    };
    let (kraken, controller) = (rings(k.accessories().unwrap()), rings(accessories(&mut c).unwrap()));
    let headers = (0..HEADERS.len() as u8).map(|h| (h, usize::from(config.leds_on_header(h)))).filter(|h| h.1 > 1);
    let headers: Vec<_> = headers.map(|(h, leds)| (h, leds, leds)).collect();
    assert!(!headers.is_empty(), "a motherboard header has its number of LEDs set");
    println!("Every fan shows one white light going round, for {SECONDS} s. Starting in 5 s.");
    sleep(Duration::from_secs(5));

    let start = Instant::now();
    let play = |name: &'static str, mut driver: Box<dyn Driver>, lights: Vec<(u8, usize, usize)>| {
        println!("{name}: {lights:?}");
        std::thread::spawn(move || {
            let (mut frames, mut longest) = (0u32, Duration::ZERO);
            while start.elapsed() < Duration::from_secs(SECONDS) {
                let begun = Instant::now();
                let at = start.elapsed().as_secs_f64() * 0.75;
                for (light, leds, ring) in &lights {
                    let glow = |i: usize| {
                        let d = (at - (i % ring) as f64 / *ring as f64).rem_euclid(1.0);
                        [((1.0 - d.min(1.0 - d) * 8.0).max(0.0) * 255.0) as u8; 3]
                    };
                    driver.set(*light, &(0..*leds).map(glow).collect::<Vec<Rgb>>(), true).unwrap();
                }
                driver.flush().unwrap();
                sleep(driver.pause().saturating_sub(begun.elapsed()));
                longest = longest.max(begun.elapsed());
                frames += 1;
            }
            for (light, leds, _) in &lights {
                driver.set(*light, &vec![config.accent; *leds], false).unwrap();
            }
            driver.flush().unwrap();
            let rate = f64::from(frames) / SECONDS as f64;
            println!("{name}: {rate:.1} frames a second, longest gap {longest:?}");
            rate
        })
    };
    let all = [
        play("kraken", Box::new(k.lights().unwrap().unwrap()), kraken),
        play("controller", Box::new(Nzxt::open(VID, 0x2021).unwrap().unwrap()), controller),
        play("motherboard", Box::new(Mystic::open().unwrap().expect("Mystic Light connected")), headers),
    ];
    let rates = all.map(|t| t.join().unwrap());
    println!("Done. Open NOS Control to get your own lighting back.");
    assert!(rates.iter().all(|r| *r > 25.0), "every fan is as smooth as the others");
}

/// Both would send to the chip at once.
fn wait_for_the_app_to_quit() {
    let running = || {
        let processes = std::fs::read_dir("/proc").unwrap().flatten();
        processes.map(|p| std::fs::read_to_string(p.path().join("comm")).unwrap_or_default()).any(|name| name.trim() == "nos-control")
    };
    if running() {
        println!("NOS Control is still running. Choose Quit in its tray icon's menu, and this goes on by itself.");
        let begun = Instant::now();
        while running() {
            assert!(begun.elapsed() < Duration::from_secs(120), "NOS Control is still running");
            sleep(Duration::from_millis(500));
        }
        println!("It quit. Starting in 2 s, watch the fan.");
        sleep(Duration::from_secs(2));
    }
}

/// Runs everything the app does, without its window, and expects the cooler to answer throughout.
/// The app's thread for devices never ends, so each screen needs a process of its own.
fn run_worker(screen: crate::config::Screen) {
    use crate::worker::{self, Cmd};
    wait_for_the_app_to_quit();
    let rainbow = Light { effect: "org.conjurergb.rainbow".into(), values: Default::default(), speed: 4 };
    let mut config = Config::load().unwrap();
    config.screen = Some(screen);
    config.lights.values_mut().for_each(|light| *light = rainbow.clone());
    let cooling = [Channel::Pump, Channel::Fan].map(|c| (c, config.cooling(c).cloned().unwrap_or_else(|| Cooling::new(c))));
    let problems = Arc::new(AtomicUsize::new(0));
    let seen = problems.clone();
    let begun = Instant::now();
    let app = worker::start(config, Library::built_in(), Box::new(move |snap| {
        for problem in [snap.device_error, snap.screen_error].into_iter().flatten() {
            println!("    {:.1?}: {problem}", begun.elapsed());
            seen.fetch_add(1, Ordering::Relaxed);
        }
    }));
    sleep(Duration::from_secs(8));
    let connecting = problems.swap(0, Ordering::Relaxed);
    // As if speeds were changed while the lights play.
    for _ in 0..10 {
        cooling.iter().for_each(|(channel, c)| app.send(Cmd::Cooling(*channel, c.clone())).unwrap());
        sleep(Duration::from_millis(500));
    }
    let changing = problems.load(Ordering::Relaxed);
    println!("problems while connecting {connecting}, while changing speeds {changing}");
    assert_eq!(connecting + changing, 0);
}

#[test]
#[ignore = "changes real hardware"]
fn live_worker_built_in() {
    run_worker(crate::config::Screen::BuiltIn);
}

#[test]
#[ignore = "changes real hardware"]
fn live_worker_temperatures() {
    run_worker(crate::config::Screen::Temperatures);
}

/// Plays on the pump ring the way the app does, to check by eye that it follows.
#[test]
#[ignore = "changes real hardware"]
fn live_pump_ring() {
    wait_for_the_app_to_quit();
    let k = Kraken::open().unwrap().expect("Kraken connected");
    let mut lights = k.lights().unwrap().unwrap();
    let round = |lights: &mut Nzxt, channels: &[u8]| {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(7) {
            let at = begun.elapsed().as_millis() as usize / 100;
            let colors: Vec<Rgb> = (0..24).map(|i| if (i + 24 - at % 24) % 24 < 8 { [255, 0, 0] } else { [0, 0, 60] }).collect();
            channels.iter().for_each(|c| lights.set(*c, &colors, true).unwrap());
            sleep(Duration::from_millis(33));
        }
    };
    println!("Watch the pump ring.\nStep 1, 7 s: a red part going round on blue, ring only");
    round(&mut lights, &[0]);
    println!("Step 2, 7 s: the same, on the ring and the radiator fans");
    round(&mut lights, &[0, 1]);
    println!("Step 3, 5 s: nothing is sent, so the red part should stand still");
    sleep(Duration::from_secs(5));
    println!("Step 4, 4 s: plain green");
    (0..2).for_each(|c| lights.set(c, &[[0, 255, 0]; 24], false).unwrap());
    sleep(Duration::from_secs(4));
    println!("Step 5, 7 s: the red part going round again");
    round(&mut lights, &[0, 1]);
    println!("Done. In which steps did the ring do that? Open NOS Control to get your own lighting back.");
}
