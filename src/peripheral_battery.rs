//! Reads battery level from wireless peripherals (keyboard, mouse) over their
//! vendor HID protocol.
//!
//! Ported from the proof of concept at `../hidtest`, which found this
//! particular keyboard/mouse set's report format by trial and error — there
//! is no standard HID Battery Strength usage involved, just a vendor
//! output-report request answered by a matching input-report reply. Needs rw
//! access to `/dev/hidraw*`, granted by the flake's udev rule
//! (`modules/nixos/udev`) that puts those devices in the `input` group.
//!
//! Unlike `battery.rs`, wireless battery level barely changes and querying it
//! wakes the receiver, so this polls far less often, and a query (up to half
//! a second per device while it waits for a reply) only ever runs on the
//! background watcher thread, never from the UI thread.

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use libc::{POLLIN, poll, pollfd};

/// How often peripherals are re-queried.
const POLL_INTERVAL: Duration = Duration::from_secs(600);

/// How long to wait for a device to answer a single query.
const QUERY_TIMEOUT: Duration = Duration::from_millis(500);

/// One supported peripheral's vendor battery-query protocol.
///
/// Devices are matched by a case-insensitive substring of their hidraw
/// `uevent` text rather than by VID/PID, same as hidtest. When a device
/// exposes multiple hidraw interfaces, the one with the largest
/// `report_descriptor` is queried, on the theory that the richest interface
/// is the one carrying the vendor feature report.
struct Spec {
    label: &'static str,
    name_match: &'static str,
    report_id: u8,
    cmd: fn() -> Vec<u8>,
    battery_byte: usize,
}

fn mouse_cmd() -> Vec<u8> {
    let mut cmd = vec![0u8; 17];
    cmd[0] = 0x08;
    cmd[1] = 0x04;
    cmd[16] = 0x49;
    cmd
}

fn keyboard_cmd() -> Vec<u8> {
    let mut cmd = vec![0u8; 20];
    cmd[0] = 0x13;
    cmd[1] = 0x4a;
    cmd[2] = 0x01;
    cmd[19] = 0x5e;
    cmd
}

const SPECS: &[Spec] = &[
    Spec {
        label: "Mouse",
        name_match: "CX Wireless mouse",
        report_id: 0x08,
        cmd: mouse_cmd,
        battery_byte: 6,
    },
    Spec {
        label: "Keyboard",
        name_match: "Compx",
        report_id: 0x13,
        cmd: keyboard_cmd,
        battery_byte: 5,
    },
];

/// One peripheral's last known battery level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peripheral {
    pub label: String,
    /// `None` when the device didn't answer (asleep, out of range, or the
    /// receiver isn't plugged in).
    pub percent: Option<u8>,
}

/// Subscribers that want the latest readings, fanned out from the watcher
/// thread.
type Subscribers = Arc<Mutex<Vec<async_channel::Sender<Vec<Peripheral>>>>>;

/// The lazily-started watcher is shared by every subscriber.
static SUBSCRIBERS: OnceLock<Subscribers> = OnceLock::new();

/// The readings most recently sent to subscribers.
static LAST_STATE: OnceLock<Mutex<Option<Vec<Peripheral>>>> = OnceLock::new();

/// Starts the watcher thread on first use and returns the shared subscriber
/// list.
fn ensure_watcher() -> &'static Subscribers {
    SUBSCRIBERS.get_or_init(|| {
        let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
        let watcher_subscribers = subscribers.clone();
        thread::Builder::new()
            .name("peripheral-battery".to_string())
            .spawn(move || watch(&watcher_subscribers))
            .ok();
        subscribers
    })
}

/// Subscribes to peripheral battery changes.
///
/// A new subscriber immediately receives the last known readings, so it does
/// not have to wait for the next poll (up to [`POLL_INTERVAL`] later).
pub fn subscribe() -> async_channel::Receiver<Vec<Peripheral>> {
    let (sender, receiver) = async_channel::unbounded();

    crate::sync::lock(ensure_watcher()).push(sender.clone());

    if let Some(state) = crate::sync::lock(LAST_STATE.get_or_init(|| Mutex::new(None))).clone() {
        let _ = sender.try_send(state);
    }

    receiver
}

/// The last known readings, or an empty list before the first poll completes.
///
/// Never touches hardware — safe to call from the render path, unlike a
/// direct query which can block for up to [`QUERY_TIMEOUT`] per device.
pub fn snapshot() -> Vec<Peripheral> {
    ensure_watcher();
    crate::sync::lock(LAST_STATE.get_or_init(|| Mutex::new(None)))
        .clone()
        .unwrap_or_default()
}

/// Polls every known peripheral until the process exits.
fn watch(subscribers: &Subscribers) {
    let mut last_sent: Option<Vec<Peripheral>> = None;

    loop {
        let state: Vec<Peripheral> = SPECS
            .iter()
            .map(|spec| Peripheral {
                label: spec.label.to_string(),
                percent: query_device(spec),
            })
            .collect();

        if last_sent.as_ref() != Some(&state) {
            last_sent = Some(state.clone());
            *crate::sync::lock(LAST_STATE.get_or_init(|| Mutex::new(None))) = Some(state.clone());
            publish(subscribers, state);
        }

        thread::sleep(POLL_INTERVAL);
    }
}

/// Fans `state` out to every live subscriber.
fn publish(subscribers: &Subscribers, state: Vec<Peripheral>) {
    let mut subscribers = crate::sync::lock(subscribers);
    subscribers.retain(|sender| !sender.is_closed());
    for sender in subscribers.iter() {
        let _ = sender.try_send(state.clone());
    }
}

/// Finds `spec`'s device fresh (so a dongle replug or sleeping receiver is
/// picked up on the next poll) and queries its battery level.
fn query_device(spec: &Spec) -> Option<u8> {
    let path = find_hid(spec.name_match).ok()?;
    let mut device = HidDevice::open(&path).ok()?;

    match device.query(spec.report_id, &(spec.cmd)(), spec.battery_byte) {
        Ok(percent) => Some(percent),
        Err(err) => {
            eprintln!("gpui-shell: couldn't read {} battery: {err}", spec.label);
            None
        }
    }
}

struct HidDevice {
    file: fs::File,
}

impl HidDevice {
    fn open(path: &Path) -> io::Result<Self> {
        let file = fs::OpenOptions::new().read(true).write(true).open(path)?;

        let fd = file.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }

        Ok(Self { file })
    }

    fn drain(&mut self) {
        let mut buf = [0u8; 64];
        loop {
            match self.file.read(&mut buf) {
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    fn query(&mut self, report_id: u8, cmd: &[u8], battery_byte: usize) -> io::Result<u8> {
        self.drain();
        self.file.write_all(cmd)?;

        let fd = self.file.as_raw_fd();
        let deadline = Instant::now() + QUERY_TIMEOUT;

        loop {
            if Instant::now() >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
            }

            let remaining = (deadline - Instant::now()).as_millis() as i32;
            let mut pfd = pollfd {
                fd,
                events: POLLIN,
                revents: 0,
            };
            let rc = unsafe { poll(&mut pfd, 1, remaining) };
            if rc <= 0 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
            }

            let mut buf = [0u8; 64];
            if let Ok(n) = self.file.read(&mut buf)
                && n > battery_byte
                && buf[0] == report_id
                && buf[1] == cmd[1]
            {
                return Ok(buf[battery_byte]);
            }
        }
    }
}

/// A hidraw interface that might be the one `target` names.
struct Candidate {
    path: PathBuf,
    desc_len: usize,
}

/// Every hidraw interface whose `uevent` text contains `target`.
fn collect(target: &str) -> io::Result<Vec<Candidate>> {
    let mut candidates = Vec::new();

    for entry in fs::read_dir("/sys/class/hidraw")? {
        let hid = entry?.path();
        let device = hid.join("device");

        let Ok(uevent) = fs::read_to_string(device.join("uevent")) else {
            continue;
        };
        if !uevent.to_lowercase().contains(&target.to_lowercase()) {
            continue;
        }
        let Some(iface) = hid.file_name() else {
            continue;
        };

        let desc_len = fs::read(device.join("report_descriptor"))
            .map(|bytes| bytes.len())
            .unwrap_or(0);

        candidates.push(Candidate {
            path: Path::new("/dev").join(iface),
            desc_len,
        });
    }

    Ok(candidates)
}

/// Picks the candidate most likely to carry the vendor feature report: the
/// one with the largest report descriptor.
fn pick_best(mut candidates: Vec<Candidate>) -> io::Result<Candidate> {
    if candidates.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no matching HID device",
        ));
    }

    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.desc_len));
    Ok(candidates.remove(0))
}

fn find_hid(target: &str) -> io::Result<PathBuf> {
    pick_best(collect(target)?).map(|candidate| candidate.path)
}
