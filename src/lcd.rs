//! Pictures for the Kraken's round 640×640 LCD: the live temperature screen, and still images and
//! GIFs converted to what the cooler accepts.

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;
use std::sync::LazyLock;
use std::thread;

use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont, point};
use image::codecs::gif::GifDecoder;
use image::imageops::{self, FilterType};
use image::{AnimationDecoder, Rgba, RgbaImage};

use crate::hw::kraken::{LCD, MAX_ASSET};
use crate::effects::Rgb;

static BOLD: LazyLock<FontRef<'static>> = LazyLock::new(|| font(include_bytes!("../assets/Inter-SemiBold.ttf")));
static MEDIUM: LazyLock<FontRef<'static>> = LazyLock::new(|| font(include_bytes!("../assets/Inter-Medium.ttf")));

fn font(bytes: &'static [u8]) -> FontRef<'static> {
    FontRef::try_from_slice(bytes).expect("bundled font is valid")
}

/// One value on the temperature screen; `None` when its sensor is missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub label: &'static str,
    pub celsius: Option<f32>,
}

const BACKGROUND: Rgba<u8> = Rgba([8, 8, 12, 255]);
const TRACK: Rgb = [38, 38, 48];
const LABEL: Rgb = [150, 150, 165];
const HOT: Rgb = [239, 68, 68];

/// Draws up to three readings, with a gauge around the rim following the first one.
pub fn temperatures(readings: &[Reading], accent: Rgb) -> RgbaImage {
    let mut img = RgbaImage::from_pixel(LCD, LCD, BACKGROUND);
    let level = readings.first().and_then(|r| r.celsius).map_or(0.0, |c| ((c - 20.0) / 70.0).clamp(0.0, 1.0));
    gauge(&mut img, level, accent);

    let ink = |r: &Reading| if r.celsius.is_some_and(|c| c >= 85.0) { HOT } else { [255; 3] };
    match readings {
        [] => {}
        [one] => {
            text(&mut img, &BOLD, &degrees(one), 230.0, 320.0, 340.0, ink(one));
            text(&mut img, &MEDIUM, one.label, 46.0, 320.0, 490.0, LABEL);
        }
        [a, b] => {
            for (r, x) in [(a, 200.0), (b, 440.0)] {
                text(&mut img, &BOLD, &degrees(r), 140.0, x, 320.0, ink(r));
                text(&mut img, &MEDIUM, r.label, 38.0, x, 425.0, LABEL);
            }
            fill(&mut img, 318..322, 235..425, TRACK);
        }
        [a, b, c, ..] => {
            text(&mut img, &BOLD, &degrees(a), 170.0, 320.0, 215.0, ink(a));
            text(&mut img, &MEDIUM, a.label, 36.0, 320.0, 325.0, LABEL);
            for (r, x) in [(b, 215.0), (c, 425.0)] {
                text(&mut img, &BOLD, &degrees(r), 100.0, x, 425.0, ink(r));
                text(&mut img, &MEDIUM, r.label, 32.0, x, 500.0, LABEL);
            }
        }
    }
    img
}

pub fn degrees(r: &Reading) -> String {
    r.celsius.map_or_else(|| "–".into(), |c| format!("{c:.0}°"))
}

fn blend(px: &mut Rgba<u8>, color: Rgb, alpha: f32) {
    for (dst, src) in px.0.iter_mut().zip(color) {
        *dst = (f32::from(*dst) + (f32::from(src) - f32::from(*dst)) * alpha.clamp(0.0, 1.0)).round() as u8;
    }
}

fn fill(img: &mut RgbaImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>, color: Rgb) {
    for y in ys {
        for x in xs.clone() {
            blend(img.get_pixel_mut(x, y), color, 1.0);
        }
    }
}

/// A 270° arc open at the bottom, with rounded ends.
fn gauge(img: &mut RgbaImage, level: f32, accent: Rgb) {
    const RADIUS: f32 = 292.0;
    const HALF: f32 = 11.0;
    const SWEEP: f32 = 270.0;
    let centre = LCD as f32 / 2.0;
    let cap = |deg: f32| {
        let a = (deg + 135.0).to_radians();
        (centre + RADIUS * a.cos(), centre + RADIUS * a.sin())
    };
    let coverage = |x: f32, y: f32, end: f32| {
        let (dx, dy) = (x - centre, y - centre);
        // Degrees clockwise from the lower-left opening.
        let angle = (dy.atan2(dx).to_degrees() - 135.0).rem_euclid(360.0);
        let distance = if angle <= end {
            (dx.hypot(dy) - RADIUS).abs()
        } else {
            [cap(0.0), cap(end)].iter().map(|(cx, cy)| (x - cx).hypot(y - cy)).fold(f32::MAX, f32::min)
        };
        HALF + 0.5 - distance
    };
    for (x, y, px) in img.enumerate_pixels_mut() {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        if ((x - centre).hypot(y - centre) - RADIUS).abs() > HALF + 1.0 {
            continue;
        }
        blend(px, TRACK, coverage(x, y, SWEEP));
        if level > 0.0 {
            blend(px, accent, coverage(x, y, SWEEP * level));
        }
    }
}

/// Draws `s` centred on (`cx`, `cy`).
fn text(img: &mut RgbaImage, font: &FontRef<'_>, s: &str, size: f32, cx: f32, cy: f32, color: Rgb) {
    let font = font.as_scaled(PxScale::from(size));
    let mut glyphs: Vec<Glyph> = Vec::new();
    let mut x = 0.0;
    for c in s.chars() {
        let id = font.glyph_id(c);
        if let Some(last) = glyphs.last() {
            x += font.kern(last.id, id);
        }
        glyphs.push(id.with_scale_and_position(size, point(x, 0.0)));
        // A trailing degree sign hangs, so the digits stay centred.
        if c != '°' {
            x += font.h_advance(id);
        }
    }
    let baseline = cy + size * 0.27;
    for mut glyph in glyphs {
        glyph.position.x += cx - x / 2.0;
        glyph.position.y = baseline;
        let Some(outline) = font.outline_glyph(glyph) else { continue };
        let origin = outline.px_bounds().min;
        outline.draw(|gx, gy, alpha| {
            let (px, py) = (origin.x as i32 + gx as i32, origin.y as i32 + gy as i32);
            if let (Ok(px), Ok(py)) = (u32::try_from(px), u32::try_from(py))
                && let Some(p) = img.get_pixel_mut_checked(px, py)
            {
                blend(p, color, alpha);
            }
        });
    }
}

/// Turns `img` by `quarters` clockwise: the cooler only rotates its own screens, not uploads.
pub fn rotate(img: RgbaImage, quarters: u8) -> RgbaImage {
    match quarters & 3 {
        1 => imageops::rotate90(&img),
        2 => imageops::rotate180(&img),
        3 => imageops::rotate270(&img),
        _ => img,
    }
}

/// Raw upload bytes for a still image. The cooler ignores the fourth byte.
pub fn raw(img: &RgbaImage) -> Vec<u8> {
    img.pixels().flat_map(|Rgba([r, g, b, _])| [*r, *g, *b, 0]).collect()
}

/// Most frames held while converting, at 1.6 MB each. Longer GIFs lose every other frame.
const MAX_FRAMES: usize = 400;

/// A file made ready for the LCD.
pub enum Media {
    Still(RgbaImage),
    Animation { gif: Vec<u8>, preview: RgbaImage },
}

impl Media {
    pub fn preview(&self) -> &RgbaImage {
        match self {
            Media::Still(img) | Media::Animation { preview: img, .. } => img,
        }
    }
}

/// Loads an image or GIF, cropped to a centred square. Previews are upright; an animation is
/// already turned by `quarters`.
pub fn load(path: &Path, quarters: u8) -> Result<Media, String> {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    let open = || File::open(path).map(BufReader::new).map_err(|e| format!("{name}: {e}"));
    let format = image::ImageReader::new(open()?).with_guessed_format().map_err(|e| format!("{name}: {e}"))?.format();

    if format == Some(image::ImageFormat::Gif) {
        let decoder = GifDecoder::new(open()?).map_err(|e| format!("{name}: {e}"))?;
        let mut frames = Vec::new();
        for frame in decoder.into_frames() {
            let frame = frame.map_err(|e| format!("{name}: {e}"))?;
            let (num, den) = frame.delay().numer_denom_ms();
            // Browsers show frames without a sensible delay for 100 ms; do the same.
            let ms = num / den.max(1);
            frames.push((square(frame.buffer()), if ms < 20 { 100 } else { ms }));
            if frames.len() > MAX_FRAMES {
                frames = thin(frames);
            }
        }
        if frames.len() > 1 {
            let preview = frames[0].0.clone();
            let gif = encode(frames, quarters).map_err(|e| format!("{name}: {e}"))?;
            return Ok(Media::Animation { gif, preview });
        }
    }
    let img = image::ImageReader::new(open()?)
        .with_guessed_format()
        .map_err(|e| format!("{name}: {e}"))?
        .decode()
        .map_err(|e| format!("{name}: {e}"))?;
    Ok(Media::Still(square(&img.into_rgba8())))
}

/// Centre-crops to a square, scales to the LCD and flattens transparency onto black.
fn square(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let side = w.min(h).max(1);
    let crop = imageops::crop_imm(img, (w - side.min(w)) / 2, (h - side.min(h)) / 2, side, side).to_image();
    let mut out = if side == LCD { crop } else { imageops::resize(&crop, LCD, LCD, FilterType::Triangle) };
    for px in out.pixels_mut() {
        let a = u16::from(px.0[3]);
        for c in &mut px.0[..3] {
            *c = (u16::from(*c) * a / 255) as u8;
        }
        px.0[3] = 255;
    }
    out
}

/// Encodes frames for the LCD, dropping every other one until the result fits in its memory.
fn encode(mut frames: Vec<(RgbaImage, u32)>, quarters: u8) -> Result<Vec<u8>, String> {
    loop {
        let encoded = encode_frames(&frames, quarters);
        let gif = write_gif(encoded).map_err(|e| e.to_string())?;
        if gif.len() <= MAX_ASSET {
            return Ok(gif);
        }
        if frames.len() < 2 {
            return Err("too large for the LCD's memory".into());
        }
        frames = thin(frames);
    }
}

/// Drops every other frame, showing the rest for longer so playing time stays the same.
fn thin(frames: Vec<(RgbaImage, u32)>) -> Vec<(RgbaImage, u32)> {
    let mut kept: Vec<(RgbaImage, u32)> = Vec::with_capacity(frames.len() / 2 + 1);
    for (i, (img, ms)) in frames.into_iter().enumerate() {
        match kept.last_mut() {
            Some(last) if i % 2 == 1 => last.1 += ms,
            _ => kept.push((img, ms)),
        }
    }
    kept
}

fn encode_frames(frames: &[(RgbaImage, u32)], quarters: u8) -> Vec<gif::Frame<'static>> {
    let threads = thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let per_thread = frames.len().div_ceil(threads).max(1);
    thread::scope(|scope| {
        let jobs: Vec<_> = frames
            .chunks(per_thread)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(img, ms)| {
                            let mut pixels = rotate(img.clone(), quarters).into_raw();
                            let mut frame = gif::Frame::from_rgba_speed(LCD as u16, LCD as u16, &mut pixels, 10);
                            frame.delay = u16::try_from(ms / 10).unwrap_or(u16::MAX).max(2);
                            frame.make_lzw_pre_encoded();
                            frame
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        jobs.into_iter().flat_map(|job| job.join().expect("frame encoder panicked")).collect()
    })
}

fn write_gif(frames: Vec<gif::Frame<'static>>) -> Result<Vec<u8>, gif::EncodingError> {
    let mut out = Cursor::new(Vec::new());
    let mut encoder = gif::Encoder::new(&mut out, LCD as u16, LCD as u16, &[])?;
    encoder.set_repeat(gif::Repeat::Infinite)?;
    for frame in &frames {
        encoder.write_lzw_pre_encoded_frame(frame)?;
    }
    drop(encoder);
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_gif(path: &Path, frames: u32) {
        let file = File::create(path).unwrap();
        let mut encoder = image::codecs::gif::GifEncoder::new(file);
        for i in 0..frames {
            let img = RgbaImage::from_fn(80, 40, |x, _| if x < 40 { Rgba([255, (i * 9) as u8, 0, 255]) } else { Rgba([0, 0, 255, 255]) });
            let delay = image::Delay::from_numer_denom_ms(50, 1);
            encoder.encode_frame(image::Frame::from_parts(img, 0, 0, delay)).unwrap();
        }
    }

    #[test]
    fn gifs_become_lcd_sized_and_keep_their_timing() {
        let path = std::env::temp_dir().join(format!("nos-control-test-{}.gif", std::process::id()));
        sample_gif(&path, 5);
        let media = load(&path, 1);
        std::fs::remove_file(&path).unwrap();
        let Ok(Media::Animation { gif, preview }) = media else { panic!("expected an animation") };
        assert_eq!(preview.dimensions(), (LCD, LCD));
        assert!(preview.get_pixel(10, 320).0[0] > 200, "the preview stays upright: red on the left");

        let frames: Vec<_> = GifDecoder::new(Cursor::new(gif)).unwrap().into_frames().map(Result::unwrap).collect();
        assert_eq!(frames.len(), 5);
        assert_eq!(frames[0].delay().numer_denom_ms(), (50, 1));
        assert_eq!(frames[0].buffer().dimensions(), (LCD, LCD));
        assert!(frames[0].buffer().get_pixel(320, 10).0[0] > 200, "a quarter turn puts the left edge on top");
    }

    #[test]
    fn thinning_halves_frames_but_not_playing_time() {
        let frames: Vec<_> = (0..5).map(|i| (RgbaImage::new(1, 1), 10 + i)).collect();
        let thinned = thin(frames);
        assert_eq!(thinned.iter().map(|f| f.1).collect::<Vec<_>>(), [21, 25, 14]);
    }

    #[test]
    fn unreadable_files_are_reported_by_name() {
        let Err(e) = load(Path::new("/nonexistent/cat.gif"), 0) else { panic!("expected an error") };
        assert!(e.starts_with("cat.gif: "), "{e}");
    }

    #[test]
    fn stills_are_four_bytes_a_pixel() {
        let img = temperatures(&[Reading { label: "CPU", celsius: Some(50.0) }], [0, 255, 0]);
        assert_eq!(raw(&img).len(), (LCD * LCD * 4) as usize);
    }
}
