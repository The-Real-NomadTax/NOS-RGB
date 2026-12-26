//! Checks against the real devices. They change speeds, lights and the LCD, so they only run when
//! asked: `cargo test live -- --ignored --nocapture`.

use std::thread::sleep;
use std::time::Duration;

use image::{Rgba, RgbaImage};

use super::board::{Board, Fan};
use super::hid::Hid;
use super::kraken::{Asset, Channel, Kraken, LCD, VID, asset_kib};
use super::lights::{Effect, Light, accessories};
use super::mystic::{HEADERS, Mystic};
use crate::config::Cooling;
use crate::lcd::{self, Reading};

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

    let path = std::env::temp_dir().join(format!("nos-rgb-live-{}.gif", std::process::id()));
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

#[test]
#[ignore = "changes real hardware"]
fn live_lights() {
    let mut k = Kraken::open().unwrap().expect("Kraken connected");
    let mut c = Hid::open(VID, 0x2021).unwrap().expect("controller connected");
    let found = accessories(&mut c).unwrap();
    println!("controller {found:?}");
    let mut all = |light: &Light| {
        (0..2).for_each(|ch| k.set_light(ch, light).unwrap());
        (0..3).for_each(|ch| c.send(&light.report(ch)).unwrap());
        sleep(Duration::from_secs(2));
    };
    for colors in [vec![[255, 0, 0]], vec![[0, 255, 0]], vec![[0, 0, 255]]] {
        all(&Light { effect: Effect::Static, colors, speed: 2, reverse: false });
    }
    all(&Light { effect: Effect::RainbowFlow, colors: vec![], speed: 4, reverse: false });
    all(&Light::default());
    accessories(&mut c).expect("the controller still answers");
    k.accessories().expect("the cooler still answers");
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
    println!("before {before:02x?}");
    let mut results = Vec::new();
    for (effect, color) in [
        (Effect::Static, [255, 0, 0]),
        (Effect::Static, [0, 255, 0]),
        (Effect::Static, [0, 0, 255]),
        (Effect::RainbowFlow, [0; 3]),
    ] {
        let mut m = open();
        let light = Light { effect, colors: vec![color], speed: 2, reverse: false };
        (0..HEADERS.len()).for_each(|i| m.set_light(i, &light).unwrap());
        sleep(Duration::from_secs(2));
        // Read back on a fresh connection, so this is the chip's answer and not our own copy.
        results.push((m.rows(), open().rows()));
    }
    open().restore(&before).unwrap();
    for (sent, held) in results {
        println!("held {held:02x?}");
        assert_eq!(sent, held);
    }
}
