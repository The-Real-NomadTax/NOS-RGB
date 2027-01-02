//! Plays effects on one device's lights, on a thread of its own so that a slow device never holds
//! up the others.

use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::effects::{Place, Rgb, Show};

/// How often a still picture is sent again to devices that may drop it.
const REFRESH: Duration = Duration::from_secs(1);

/// A device that can be told what color each of its LEDs has.
pub trait Driver: Send + 'static {
    /// Sets a light's colors, one per LED. `moving` tells whether more will follow soon; if not,
    /// the device should keep these by itself.
    fn set(&mut self, light: u8, colors: &[Rgb], moving: bool) -> io::Result<()>;

    /// Called after the lights that changed were set.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Shortest time the device needs before the next change.
    fn pause(&self) -> Duration;

    /// Whether still colors stay without being sent again.
    fn keeps(&self, colors: &[Rgb]) -> bool;

    /// Whether the last colors set are all on the lights, for devices that spread them over time.
    fn settled(&self) -> bool {
        true
    }

    /// Called when the app quits.
    fn release(&mut self) {}
}

/// One light and where its LEDs are on the effect's canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub light: u8,
    pub leds: Vec<Place>,
}

enum News {
    Play(u8, Show),
    Arrange(Layout),
    Quit,
}

/// Dropping it ends the thread and leaves the lights as they are.
pub struct Stage {
    tx: Sender<News>,
    thread: JoinHandle<()>,
}

impl Stage {
    /// `failed` is called if the device stops taking colors, which ends the thread.
    pub fn start(driver: impl Driver, layouts: Vec<Layout>, failed: impl FnOnce(io::Error) + Send + 'static) -> Stage {
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("lights".into())
            .spawn(move || {
                if let Err(e) = run(driver, layouts, &rx) {
                    failed(e);
                }
            })
            .expect("can start a thread");
        Stage { tx, thread }
    }

    pub fn play(&self, light: u8, show: Show) {
        let _ = self.tx.send(News::Play(light, show));
    }

    /// Lets the device go back to its own lighting, if it wants to, and waits for that.
    pub fn quit(self) {
        let _ = self.tx.send(News::Quit);
        let _ = self.thread.join();
    }

    /// Changes where a light's LEDs are, and how many it has.
    pub fn arrange(&self, layout: Layout) {
        let _ = self.tx.send(News::Arrange(layout));
    }
}

struct Part {
    layout: Layout,
    show: Option<Show>,
    /// The last colors sent, whether they were moving, and when.
    sent: Option<(Vec<Rgb>, bool, Instant)>,
}

fn run(mut driver: impl Driver, layouts: Vec<Layout>, rx: &Receiver<News>) -> io::Result<()> {
    let mut parts: Vec<Part> = layouts.into_iter().map(|layout| Part { layout, show: None, sent: None }).collect();
    let mut next = Instant::now();
    loop {
        let now = Instant::now();
        let moving = parts.iter().any(|p| p.sent.as_ref().is_some_and(|s| s.1));
        let fades = parts.iter().filter_map(|p| p.sent.as_ref()).any(|(colors, _, _)| !driver.keeps(colors));
        let news = if moving {
            rx.recv_timeout(next.saturating_duration_since(now))
        } else if fades {
            rx.recv_timeout(REFRESH)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let first = match news {
            Ok(first) => Some(first),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        thread::sleep(next.saturating_duration_since(Instant::now()));
        // Dragging a slider queues many; the last one for each light wins.
        for news in first.into_iter().chain(rx.try_iter()) {
            let light = match &news {
                News::Play(light, _) => *light,
                News::Arrange(layout) => layout.light,
                News::Quit => {
                    driver.release();
                    return Ok(());
                }
            };
            let Some(part) = parts.iter_mut().find(|p| p.layout.light == light) else { continue };
            match news {
                News::Play(_, show) => part.show = Some(show),
                News::Arrange(layout) => {
                    part.layout = layout;
                    part.sent = None;
                }
                News::Quit => unreachable!("handled above"),
            }
        }

        let now = Instant::now();
        let mut changed = false;
        for part in &mut parts {
            let Some(show) = &mut part.show else { continue };
            let moving = show.moves(now);
            let colors = show.colors(now, &part.layout.leds);
            let current = part.sent.as_ref().is_some_and(|(old, was, at)| {
                *old == colors && *was == moving && driver.settled() && (driver.keeps(old) && !moving || at.elapsed() < REFRESH)
            });
            if !current {
                driver.set(part.layout.light, &colors, moving)?;
                part.sent = Some((colors, moving, now));
                changed = true;
            }
        }
        if changed {
            driver.flush()?;
            next = now + driver.pause();
        } else {
            next = now + driver.pause().min(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{Library, Light};

    type Seen = (u8, Vec<Rgb>, bool);

    struct Fake {
        seen: Sender<Seen>,
        broken: bool,
    }

    impl Driver for Fake {
        fn set(&mut self, light: u8, colors: &[Rgb], moving: bool) -> io::Result<()> {
            if self.broken {
                return Err(io::Error::other("gone"));
            }
            let _ = self.seen.send((light, colors.to_vec(), moving));
            Ok(())
        }

        fn pause(&self) -> Duration {
            Duration::from_millis(5)
        }

        fn keeps(&self, _: &[Rgb]) -> bool {
            true
        }
    }

    fn show(light: &Light) -> Show {
        Show::new(Library::built_in().get(&light.effect).unwrap(), light).unwrap()
    }

    fn start(broken: bool) -> (Stage, Receiver<Seen>, Receiver<io::Error>) {
        let (seen, sets) = mpsc::channel();
        let (tx, errors) = mpsc::channel();
        let layouts = vec![Layout { light: 4, leds: vec![[0.0, 0.5], [0.5, 0.5]] }];
        (Stage::start(Fake { seen, broken }, layouts, move |e| drop(tx.send(e))), sets, errors)
    }

    #[test]
    fn still_colors_are_sent_once_and_moving_ones_keep_coming() {
        let wait = Duration::from_secs(5);
        let (stage, sets, _) = start(false);
        stage.play(9, show(&Light::default())); // A light the device doesn't have.
        stage.play(4, show(&Light::one_color([1, 2, 3])));
        assert_eq!(sets.recv_timeout(wait).unwrap(), (4, vec![[1, 2, 3]; 2], false));
        assert!(sets.recv_timeout(Duration::from_millis(60)).is_err(), "nothing changed");

        let mut light = Light::default();
        light.pick("org.conjurergb.rainbow");
        stage.play(4, show(&light));
        let (_, first, moving) = sets.recv_timeout(wait).unwrap();
        assert!(moving && first[0] != first[1]);
        assert_ne!(sets.recv_timeout(wait).unwrap().1, first);

        stage.play(4, show(&Light::one_color([7, 7, 7])));
        let last = std::iter::from_fn(|| sets.recv_timeout(Duration::from_millis(200)).ok()).last().unwrap();
        assert_eq!(last, (4, vec![[7, 7, 7]; 2], false));
    }

    #[test]
    fn a_light_with_more_leds_is_sent_again() {
        let wait = Duration::from_secs(5);
        let (stage, sets, _) = start(false);
        stage.play(4, show(&Light::one_color([1, 2, 3])));
        assert_eq!(sets.recv_timeout(wait).unwrap().1.len(), 2);
        stage.arrange(Layout { light: 9, leds: vec![] }); // A light the device doesn't have.
        stage.arrange(Layout { light: 4, leds: vec![[0.5, 0.5]; 5] });
        assert_eq!(sets.recv_timeout(wait).unwrap(), (4, vec![[1, 2, 3]; 5], false));
    }

    #[test]
    fn a_lost_device_is_reported() {
        let (stage, _, errors) = start(true);
        stage.play(4, show(&Light::default()));
        assert_eq!(errors.recv_timeout(Duration::from_secs(5)).unwrap().to_string(), "gone");
    }
}
