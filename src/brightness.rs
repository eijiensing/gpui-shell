//! Watches the display backlight through Linux's sysfs backlight interface.
//!
//! Unlike battery capacity, brightness only changes when something asks it to
//! (niri's `XF86MonBrightness*` keybinds run `brightnessctl`), and the OSD
//! exists specifically to reflect that promptly, so this polls much faster
//! than battery.rs - a couple of small file reads several times a second
//! costs nothing worth avoiding.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// How often the sysfs files are re-read.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Where the kernel exposes backlight devices.
const BACKLIGHT: &str = "/sys/class/backlight";

/// The display backlight's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brightness {
    /// No backlight device was found, as on a desktop with no panel.
    Absent,
    /// A backlight device is present.
    Present {
        /// Level in whole percent (`0..=100`), relative to the device's own
        /// `max_brightness`.
        percent: u8,
    },
}

/// Subscribers that want the latest state, fanned out from the watcher thread.
type Subscribers = Arc<Mutex<Vec<async_channel::Sender<Brightness>>>>;

/// The lazily-started watcher is shared by every subscriber.
static SUBSCRIBERS: OnceLock<Subscribers> = OnceLock::new();

/// The state most recently sent to subscribers.
static LAST_STATE: OnceLock<Mutex<Option<Brightness>>> = OnceLock::new();

/// Subscribes to brightness changes.
///
/// The watcher is started on the first call and lives for the lifetime of the
/// process. A new subscriber immediately receives the last known state, so it
/// does not have to wait for the next poll.
pub fn subscribe() -> async_channel::Receiver<Brightness> {
    let (sender, receiver) = async_channel::unbounded();

    let subscribers = SUBSCRIBERS.get_or_init(|| {
        let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
        let watcher_subscribers = subscribers.clone();
        thread::Builder::new()
            .name("brightness".to_string())
            .spawn(move || watch(&watcher_subscribers))
            .ok();
        subscribers
    });

    crate::sync::lock(subscribers).push(sender.clone());

    if let Some(state) = *crate::sync::lock(LAST_STATE.get_or_init(|| Mutex::new(None))) {
        let _ = sender.try_send(state);
    }

    receiver
}

/// Polls the backlight until the process exits.
fn watch(subscribers: &Subscribers) {
    let mut last_sent: Option<Brightness> = None;

    loop {
        let state = read_brightness(Path::new(BACKLIGHT));
        if last_sent != Some(state) {
            last_sent = Some(state);
            *crate::sync::lock(LAST_STATE.get_or_init(|| Mutex::new(None))) = Some(state);
            publish(subscribers, state);
        }

        thread::sleep(POLL_INTERVAL);
    }
}

/// Fans `state` out to every live subscriber.
fn publish(subscribers: &Subscribers, state: Brightness) {
    let mut subscribers = crate::sync::lock(subscribers);
    // Windows can be re-created, so drop subscribers whose receiver is gone.
    subscribers.retain(|sender| !sender.is_closed());
    for sender in subscribers.iter() {
        let _ = sender.try_send(state);
    }
}

/// Finds the backlight device with the finest resolution (largest
/// `max_brightness`) under `root` and reads its current level.
///
/// Several candidates can exist (e.g. a duplicate `acpi_video0` alongside the
/// real panel); preferring the richest one mirrors hidtest's heuristic of
/// picking the hidraw interface with the largest report descriptor. The
/// directory is a parameter so tests can point at a temporary tree.
fn read_brightness(root: &Path) -> Brightness {
    let Ok(entries) = fs::read_dir(root) else {
        return Brightness::Absent;
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    // Keeps the result stable between polls, and breaks max-resolution ties
    // deterministically.
    paths.sort();

    let mut best: Option<(u32, u32)> = None; // (max_brightness, brightness)
    for path in &paths {
        let Some(max) = read_field(path, "max_brightness").and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        if max == 0 {
            continue;
        }
        let Some(current) =
            read_field(path, "brightness").and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };

        if best.is_none_or(|(best_max, _)| max > best_max) {
            best = Some((max, current));
        }
    }

    match best {
        Some((max, current)) => Brightness::Present {
            percent: ((current.min(max) as f64 / f64::from(max)) * 100.0).round() as u8,
        },
        None => Brightness::Absent,
    }
}

/// Reads a sysfs field, trimming the trailing newline.
fn read_field(directory: &Path, name: &str) -> Option<String> {
    fs::read_to_string(directory.join(name))
        .ok()
        .map(|value| value.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    /// Temporary backlight directory removed when the test finishes.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("gpui-shell-brightness-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn device(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(&path).unwrap();
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(directory: &Path, name: &str, value: &str) {
        fs::write(directory.join(name), value).unwrap();
    }

    #[test]
    fn a_machine_without_backlight_devices_has_no_brightness() {
        let fixture = Fixture::new();
        assert_eq!(read_brightness(&fixture.0), Brightness::Absent);
    }

    #[test]
    fn reads_the_backlight_level_as_a_percentage() {
        let fixture = Fixture::new();
        let device = fixture.device("intel_backlight");
        write(&device, "max_brightness", "1000\n");
        write(&device, "brightness", "500\n");

        assert_eq!(
            read_brightness(&fixture.0),
            Brightness::Present { percent: 50 }
        );
    }

    #[test]
    fn prefers_the_device_with_the_finest_resolution() {
        let fixture = Fixture::new();
        let coarse = fixture.device("acpi_video0");
        write(&coarse, "max_brightness", "7\n");
        write(&coarse, "brightness", "7\n");
        let fine = fixture.device("intel_backlight");
        write(&fine, "max_brightness", "1000\n");
        write(&fine, "brightness", "250\n");

        assert_eq!(
            read_brightness(&fixture.0),
            Brightness::Present { percent: 25 }
        );
    }

    #[test]
    fn ignores_a_device_with_zero_max_brightness() {
        let fixture = Fixture::new();
        let broken = fixture.device("broken");
        write(&broken, "max_brightness", "0\n");
        write(&broken, "brightness", "0\n");

        assert_eq!(read_brightness(&fixture.0), Brightness::Absent);
    }
}
