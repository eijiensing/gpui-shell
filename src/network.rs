//! NetworkManager client for the Wi-Fi screen.
//!
//! Unlike [`crate::status_notifier`], which keeps a live cache updated from
//! D-Bus signals, Wi-Fi state (the access point list, the radio switch, which
//! network is active) only needs to be fresh to within a few seconds, so every
//! request here just queries NetworkManager live over a connection kept open
//! on a dedicated thread. That keeps the worker a plain command loop instead
//! of a signal-driven cache that must be kept in sync.
//!
//! The same thread also polls in the background so [`subscribe`] can report
//! when Wi-Fi is unavailable (off, or on but joined to nothing), driving the
//! overview's `wifi-down` glyph.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use async_io::Timer;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy};

const NM_SERVICE: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";

/// `NM_DEVICE_TYPE_WIFI`.
const DEVICE_TYPE_WIFI: u32 = 2;
/// `NM_802_11_AP_FLAGS_PRIVACY`: set when the access point needs a key of some
/// kind. `WpaFlags`/`RsnFlags` are more specific but this bit alone is enough
/// to tell the UI a password is needed.
const AP_FLAG_PRIVACY: u32 = 0x1;

/// How often the background probe re-checks whether Wi-Fi is down.
const POLL_INTERVAL: Duration = Duration::from_secs(10);

/// One access point, or several sharing an SSID collapsed into one entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    /// Best signal strength seen across every access point with this SSID,
    /// `0..=100`.
    pub strength: u8,
    /// Whether joining needs a key (a password, in this screen's case).
    pub secured: bool,
    /// Whether this is the device's active access point.
    pub connected: bool,
    /// Whether a saved connection profile already exists for this SSID, so
    /// joining it again doesn't need a password re-entered.
    pub known: bool,
}

/// The Wi-Fi screen's whole picture of the system, rebuilt on every request.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub wifi_enabled: bool,
    /// Whether a Wi-Fi device exists at all. `false` on machines with no
    /// wireless hardware, where the screen has nothing to offer.
    pub device_present: bool,
    /// Connected network first, then strongest signal first.
    pub networks: Vec<Network>,
    pub error: Option<String>,
}

impl Snapshot {
    /// Whether the overview's `wifi-down` glyph should show: there is a Wi-Fi
    /// device, but it is off or not joined to anything.
    fn down(&self) -> bool {
        self.device_present
            && (!self.wifi_enabled || !self.networks.iter().any(|network| network.connected))
    }
}

type Subscribers = Arc<Mutex<Vec<Sender<bool>>>>;

struct Service {
    commands: Sender<Command>,
    subscribers: Subscribers,
}

static SERVICE: OnceLock<Service> = OnceLock::new();

enum Command {
    Snapshot(Sender<Snapshot>),
    Rescan(Sender<Result<(), String>>),
    SetEnabled(bool, Sender<Result<(), String>>),
    Connect {
        ssid: String,
        password: Option<String>,
        reply: Sender<Result<(), String>>,
    },
    Disconnect(Sender<Result<(), String>>),
    Forget {
        ssid: String,
        reply: Sender<Result<(), String>>,
    },
}

/// Starts the NetworkManager client thread. Idempotent.
pub fn start() {
    SERVICE.get_or_init(|| {
        let (commands, command_rx) = async_channel::unbounded();
        let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
        let thread_subscribers = subscribers.clone();

        let spawned = thread::Builder::new()
            .name("network-manager".to_string())
            .spawn(move || {
                if let Err(err) = zbus::block_on(run(command_rx, thread_subscribers)) {
                    eprintln!("gpui-shell: network manager client stopped: {err}");
                }
            });

        if let Err(err) = spawned {
            eprintln!("gpui-shell: could not start the network manager thread: {err}");
        }

        Service {
            commands,
            subscribers,
        }
    });
}

/// Subscribes to `wifi-down` state changes.
///
/// The first report can lag behind a change made just before subscribing by
/// up to [`POLL_INTERVAL`]; nothing in this screen depends on it being
/// instantaneous.
pub fn subscribe() -> Receiver<bool> {
    start();
    let (sender, receiver) = async_channel::unbounded();
    if let Some(service) = SERVICE.get() {
        crate::sync::lock(&service.subscribers).push(sender);
    }
    receiver
}

/// Requests a fresh look at NetworkManager's current state.
pub fn snapshot() -> Receiver<Snapshot> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Snapshot(reply));
    receiver
}

/// Asks NetworkManager to look for access points again. Returns once the scan
/// has been requested, not once it has finished; a snapshot taken immediately
/// after may not show new networks yet.
pub fn rescan() -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Rescan(reply));
    receiver
}

/// Turns the Wi-Fi radio on or off.
pub fn set_enabled(enabled: bool) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::SetEnabled(enabled, reply));
    receiver
}

/// Joins `ssid`, reusing a saved profile when one exists. `password` is
/// required the first time a secured network is joined and ignored for open
/// networks and networks NetworkManager already has a profile for.
pub fn connect(ssid: String, password: Option<String>) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Connect {
        ssid,
        password,
        reply,
    });
    receiver
}

/// Disconnects the Wi-Fi device without turning the radio off.
pub fn disconnect() -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Disconnect(reply));
    receiver
}

/// Deletes the saved connection profile for `ssid`, if one exists.
pub fn forget(ssid: String) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Forget { ssid, reply });
    receiver
}

fn send(command: Command) {
    start();
    let Some(service) = SERVICE.get() else {
        return;
    };
    let _ = service.commands.try_send(command);
}

/// The background worker: owns the connection, answers commands, and polls
/// for subscribers.
async fn run(commands: Receiver<Command>, subscribers: Subscribers) -> zbus::Result<()> {
    let connection = Connection::system().await?;

    spawn_poll(connection.clone(), subscribers);

    while let Ok(command) = commands.recv().await {
        match command {
            Command::Snapshot(reply) => {
                let _ = reply.send(build_snapshot(&connection).await).await;
            }
            Command::Rescan(reply) => {
                let _ = reply.send(rescan_device(&connection).await).await;
            }
            Command::SetEnabled(enabled, reply) => {
                let _ = reply.send(set_wireless_enabled(&connection, enabled).await).await;
            }
            Command::Connect {
                ssid,
                password,
                reply,
            } => {
                let result = connect_to(&connection, &ssid, password.as_deref()).await;
                let _ = reply.send(result).await;
            }
            Command::Disconnect(reply) => {
                let _ = reply.send(disconnect_device(&connection).await).await;
            }
            Command::Forget { ssid, reply } => {
                let _ = reply.send(forget_network(&connection, &ssid).await).await;
            }
        }
    }

    Ok(())
}

/// Recomputes `wifi-down` on a timer and reports changes to every subscriber.
fn spawn_poll(connection: Connection, subscribers: Subscribers) {
    connection
        .executor()
        .spawn(
            {
                let connection = connection.clone();
                async move {
                    let mut last_down = None;
                    loop {
                        let down = build_snapshot(&connection).await.down();
                        if last_down != Some(down) {
                            last_down = Some(down);
                            let mut subscribers = crate::sync::lock(&subscribers);
                            subscribers.retain(|sender| !sender.is_closed());
                            for sender in subscribers.iter() {
                                let _ = sender.try_send(down);
                            }
                        }
                        Timer::after(POLL_INTERVAL).await;
                    }
                }
            },
            "network-wifi-down-poll",
        )
        .detach();
}

/// Builds a short-lived proxy with caching disabled; every call here is
/// one-shot, so there is nothing to keep a property cache warm for.
async fn proxy<'c>(
    connection: &'c Connection,
    destination: &str,
    path: &str,
    interface: &str,
) -> zbus::Result<Proxy<'c>> {
    zbus::proxy::Builder::new(connection)
        .destination(destination.to_string())?
        .path(path.to_string())?
        .interface(interface.to_string())?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// The first Wi-Fi device NetworkManager reports, if any.
async fn wifi_device_path(connection: &Connection) -> Result<Option<OwnedObjectPath>, String> {
    let nm = proxy(connection, NM_SERVICE, NM_PATH, NM_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    let devices: Vec<OwnedObjectPath> = nm
        .get_property("Devices")
        .await
        .map_err(|err| err.to_string())?;

    for path in devices {
        let Ok(device) = proxy(connection, NM_SERVICE, path.as_str(), DEVICE_IFACE).await else {
            continue;
        };
        if device.get_property::<u32>("DeviceType").await == Ok(DEVICE_TYPE_WIFI) {
            return Ok(Some(path));
        }
    }

    Ok(None)
}

/// SSIDs with a saved connection profile, so the UI knows which networks can
/// be rejoined without a password and which ones can be forgotten.
async fn known_ssids(connection: &Connection) -> HashSet<String> {
    let mut known = HashSet::new();

    let Ok(settings) = proxy(connection, NM_SERVICE, SETTINGS_PATH, SETTINGS_IFACE).await else {
        return known;
    };
    let Ok(paths) = settings
        .call::<_, _, Vec<OwnedObjectPath>>("ListConnections", &())
        .await
    else {
        return known;
    };

    for path in paths {
        if let Some(ssid) = connection_ssid(connection, &path).await {
            known.insert(ssid);
        }
    }

    known
}

/// The object path of the saved connection profile for `ssid`, if any.
async fn find_connection_path(connection: &Connection, ssid: &str) -> Option<OwnedObjectPath> {
    let settings = proxy(connection, NM_SERVICE, SETTINGS_PATH, SETTINGS_IFACE)
        .await
        .ok()?;
    let paths = settings
        .call::<_, _, Vec<OwnedObjectPath>>("ListConnections", &())
        .await
        .ok()?;

    for path in paths {
        if connection_ssid(connection, &path).await.as_deref() == Some(ssid) {
            return Some(path);
        }
    }

    None
}

/// Reads the `802-11-wireless.ssid` setting of a saved connection, if it has
/// one (profiles for other device kinds don't).
async fn connection_ssid(connection: &Connection, path: &OwnedObjectPath) -> Option<String> {
    let conn = proxy(connection, NM_SERVICE, path.as_str(), CONNECTION_IFACE)
        .await
        .ok()?;
    let settings: HashMap<String, HashMap<String, OwnedValue>> =
        conn.call("GetSettings", &()).await.ok()?;
    let wireless = settings.get("802-11-wireless")?;
    let ssid: Vec<u8> = wireless.get("ssid")?.clone().try_into().ok()?;
    (!ssid.is_empty()).then(|| String::from_utf8_lossy(&ssid).into_owned())
}

/// Queries every access point the Wi-Fi device currently sees and collapses
/// them by SSID.
async fn build_snapshot(connection: &Connection) -> Snapshot {
    let nm = match proxy(connection, NM_SERVICE, NM_PATH, NM_IFACE).await {
        Ok(nm) => nm,
        Err(err) => {
            return Snapshot {
                error: Some(err.to_string()),
                ..Default::default()
            };
        }
    };
    let wifi_enabled: bool = nm.get_property("WirelessEnabled").await.unwrap_or(true);

    let device_path = match wifi_device_path(connection).await {
        Ok(Some(path)) => path,
        Ok(None) => {
            return Snapshot {
                wifi_enabled,
                device_present: false,
                ..Default::default()
            };
        }
        Err(err) => {
            return Snapshot {
                wifi_enabled,
                error: Some(err),
                ..Default::default()
            };
        }
    };

    let wireless = match proxy(connection, NM_SERVICE, device_path.as_str(), WIRELESS_IFACE).await
    {
        Ok(wireless) => wireless,
        Err(err) => {
            return Snapshot {
                wifi_enabled,
                device_present: true,
                error: Some(err.to_string()),
                ..Default::default()
            };
        }
    };

    let ap_paths: Vec<OwnedObjectPath> = wireless.get_property("AccessPoints").await.unwrap_or_default();
    let active_ap: OwnedObjectPath = wireless
        .get_property("ActiveAccessPoint")
        .await
        .unwrap_or_else(|_| OwnedObjectPath::try_from("/").unwrap());

    let known = known_ssids(connection).await;

    let mut by_ssid: HashMap<String, Network> = HashMap::new();
    for ap_path in ap_paths {
        let Ok(ap) = proxy(connection, NM_SERVICE, ap_path.as_str(), AP_IFACE).await else {
            continue;
        };
        let Ok(ssid_bytes) = ap.get_property::<Vec<u8>>("Ssid").await else {
            continue;
        };
        if ssid_bytes.is_empty() {
            // A hidden network with nothing to show or connect by.
            continue;
        }
        let ssid = String::from_utf8_lossy(&ssid_bytes).into_owned();

        let strength: u8 = ap.get_property("Strength").await.unwrap_or(0);
        let flags: u32 = ap.get_property("Flags").await.unwrap_or(0);
        let wpa_flags: u32 = ap.get_property("WpaFlags").await.unwrap_or(0);
        let rsn_flags: u32 = ap.get_property("RsnFlags").await.unwrap_or(0);
        let secured = flags & AP_FLAG_PRIVACY != 0 || wpa_flags != 0 || rsn_flags != 0;
        let connected = ap_path == active_ap;
        let network_known = known.contains(&ssid);

        by_ssid
            .entry(ssid.clone())
            .and_modify(|network| {
                network.strength = network.strength.max(strength);
                network.connected |= connected;
            })
            .or_insert(Network {
                ssid,
                strength,
                secured,
                connected,
                known: network_known,
            });
    }

    let mut networks: Vec<Network> = by_ssid.into_values().collect();
    networks.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.strength.cmp(&a.strength))
            .then(a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
    });

    Snapshot {
        wifi_enabled,
        device_present: true,
        networks,
        error: None,
    }
}

async fn rescan_device(connection: &Connection) -> Result<(), String> {
    let device_path = wifi_device_path(connection)
        .await?
        .ok_or_else(|| "no Wi-Fi device found".to_string())?;
    let wireless = proxy(connection, NM_SERVICE, device_path.as_str(), WIRELESS_IFACE)
        .await
        .map_err(|err| err.to_string())?;

    let options: HashMap<&str, Value> = HashMap::new();
    wireless
        .call::<_, _, ()>("RequestScan", &(options,))
        .await
        .map_err(|err| err.to_string())
}

async fn set_wireless_enabled(connection: &Connection, enabled: bool) -> Result<(), String> {
    let nm = proxy(connection, NM_SERVICE, NM_PATH, NM_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    nm.set_property("WirelessEnabled", enabled)
        .await
        .map_err(|err| err.to_string())
}

async fn disconnect_device(connection: &Connection) -> Result<(), String> {
    let device_path = wifi_device_path(connection)
        .await?
        .ok_or_else(|| "no Wi-Fi device found".to_string())?;
    let device = proxy(connection, NM_SERVICE, device_path.as_str(), DEVICE_IFACE)
        .await
        .map_err(|err| err.to_string())?;

    device
        .call::<_, _, ()>("Disconnect", &())
        .await
        .map_err(|err| err.to_string())
}

async fn forget_network(connection: &Connection, ssid: &str) -> Result<(), String> {
    let path = find_connection_path(connection, ssid)
        .await
        .ok_or_else(|| format!("no saved network named \u{201c}{ssid}\u{201d}"))?;
    let conn = proxy(connection, NM_SERVICE, path.as_str(), CONNECTION_IFACE)
        .await
        .map_err(|err| err.to_string())?;

    conn.call::<_, _, ()>("Delete", &())
        .await
        .map_err(|err| err.to_string())
}

/// Joins `ssid`: activates the saved profile if one exists, otherwise builds
/// and activates a new one (requiring `password` when the strongest matching
/// access point is secured).
async fn connect_to(
    connection: &Connection,
    ssid: &str,
    password: Option<&str>,
) -> Result<(), String> {
    let device_path = wifi_device_path(connection)
        .await?
        .ok_or_else(|| "no Wi-Fi device found".to_string())?;

    let wireless = proxy(connection, NM_SERVICE, device_path.as_str(), WIRELESS_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    let ap_paths: Vec<OwnedObjectPath> = wireless.get_property("AccessPoints").await.unwrap_or_default();

    let mut best: Option<(OwnedObjectPath, u8, bool)> = None;
    for ap_path in ap_paths {
        let Ok(ap) = proxy(connection, NM_SERVICE, ap_path.as_str(), AP_IFACE).await else {
            continue;
        };
        let Ok(ssid_bytes) = ap.get_property::<Vec<u8>>("Ssid").await else {
            continue;
        };
        if String::from_utf8_lossy(&ssid_bytes) != ssid {
            continue;
        }
        let strength: u8 = ap.get_property("Strength").await.unwrap_or(0);
        let flags: u32 = ap.get_property("Flags").await.unwrap_or(0);
        let wpa_flags: u32 = ap.get_property("WpaFlags").await.unwrap_or(0);
        let rsn_flags: u32 = ap.get_property("RsnFlags").await.unwrap_or(0);
        let secured = flags & AP_FLAG_PRIVACY != 0 || wpa_flags != 0 || rsn_flags != 0;

        if best.as_ref().is_none_or(|(_, best_strength, _)| strength > *best_strength) {
            best = Some((ap_path, strength, secured));
        }
    }

    let Some((ap_path, _, secured)) = best else {
        return Err("that network is no longer in range".to_string());
    };

    let nm = proxy(connection, NM_SERVICE, NM_PATH, NM_IFACE)
        .await
        .map_err(|err| err.to_string())?;

    if let Some(existing) = find_connection_path(connection, ssid).await {
        let _: OwnedObjectPath = nm
            .call("ActivateConnection", &(existing, device_path, ap_path))
            .await
            .map_err(|err| err.to_string())?;
        return Ok(());
    }

    if secured && password.is_none() {
        return Err("this network needs a password".to_string());
    }

    let mut connection_section: HashMap<&str, Value> = HashMap::new();
    connection_section.insert("id", Value::from(ssid));
    connection_section.insert("type", Value::from("802-11-wireless"));

    let mut wireless_section: HashMap<&str, Value> = HashMap::new();
    wireless_section.insert("ssid", Value::from(ssid.as_bytes().to_vec()));
    wireless_section.insert("mode", Value::from("infrastructure"));

    let mut settings: HashMap<&str, HashMap<&str, Value>> = HashMap::new();
    settings.insert("connection", connection_section);
    settings.insert("802-11-wireless", wireless_section);

    if let Some(password) = password {
        let mut security: HashMap<&str, Value> = HashMap::new();
        security.insert("key-mgmt", Value::from("wpa-psk"));
        security.insert("psk", Value::from(password));
        settings.insert("802-11-wireless-security", security);
    }

    let _: (OwnedObjectPath, OwnedObjectPath) = nm
        .call(
            "AddAndActivateConnection",
            &(settings, device_path, ap_path),
        )
        .await
        .map_err(|err| err.to_string())?;

    Ok(())
}
