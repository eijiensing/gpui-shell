//! BlueZ client for the Bluetooth screen.
//!
//! Same shape as [`crate::network`]: every request queries BlueZ live over a
//! connection kept open on a dedicated thread, rather than keeping a cache
//! synced from `PropertiesChanged` signals.
//!
//! v1 only connects to devices already paired through some other means (e.g.
//! `bluetoothctl`) — pairing a brand-new device needs a BlueZ `Agent1` that
//! answers passkey/confirmation requests, which this client does not
//! implement.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use async_io::Timer;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, Proxy};
use zbus::proxy::CacheProperties;

const BLUEZ_SERVICE: &str = "org.bluez";
const ROOT_PATH: &str = "/";
const OBJECT_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";

/// How long a requested scan runs before it is stopped automatically, so
/// closing the panel without pressing `r` again doesn't leave discovery (and
/// the radio) running indefinitely.
const DISCOVERY_DURATION: Duration = Duration::from_secs(5);

/// One known or discovered Bluetooth device.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// MAC address; the stable key used to re-find this device for a later
    /// command, same role `Network::ssid` plays in the Wi-Fi screen.
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
}

/// The Bluetooth screen's whole picture of the system, rebuilt on every
/// request.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub powered: bool,
    /// Whether any adapter exists at all. `false` on machines with no
    /// Bluetooth hardware, where the screen has nothing to offer.
    pub adapter_present: bool,
    /// Connected devices first, then paired, then by name.
    pub devices: Vec<Device>,
    pub error: Option<String>,
}

struct Service {
    commands: Sender<Command>,
}

static SERVICE: OnceLock<Service> = OnceLock::new();

enum Command {
    Snapshot(Sender<Snapshot>),
    Rescan(Sender<Result<(), String>>),
    SetPowered(bool, Sender<Result<(), String>>),
    Connect(String, Sender<Result<(), String>>),
    Disconnect(String, Sender<Result<(), String>>),
    Forget(String, Sender<Result<(), String>>),
}

/// Starts the BlueZ client thread. Idempotent.
pub fn start() {
    SERVICE.get_or_init(|| {
        let (commands, command_rx) = async_channel::unbounded();

        let spawned = thread::Builder::new()
            .name("bluez".to_string())
            .spawn(move || {
                if let Err(err) = zbus::block_on(run(command_rx)) {
                    eprintln!("gpui-shell: BlueZ client stopped: {err}");
                }
            });

        if let Err(err) = spawned {
            eprintln!("gpui-shell: could not start the BlueZ thread: {err}");
        }

        Service { commands }
    });
}

/// Requests a fresh look at BlueZ's current state.
pub fn snapshot() -> Receiver<Snapshot> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Snapshot(reply));
    receiver
}

/// Asks the adapter to scan for nearby devices for a few seconds. Returns
/// once the scan has been requested, not once it has finished.
pub fn rescan() -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Rescan(reply));
    receiver
}

/// Turns the Bluetooth radio on or off.
pub fn set_powered(enabled: bool) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::SetPowered(enabled, reply));
    receiver
}

/// Connects an already-paired device.
pub fn connect(address: String) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Connect(address, reply));
    receiver
}

/// Disconnects a device without unpairing it.
pub fn disconnect(address: String) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Disconnect(address, reply));
    receiver
}

/// Removes a device (unpairs it and forgets any bond).
pub fn forget(address: String) -> Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send(Command::Forget(address, reply));
    receiver
}

fn send(command: Command) {
    start();
    let Some(service) = SERVICE.get() else {
        return;
    };
    let _ = service.commands.try_send(command);
}

/// The background worker: owns the connection and answers commands.
async fn run(commands: Receiver<Command>) -> zbus::Result<()> {
    let connection = Connection::system().await?;

    while let Ok(command) = commands.recv().await {
        match command {
            Command::Snapshot(reply) => {
                let _ = reply.send(build_snapshot(&connection).await).await;
            }
            Command::Rescan(reply) => {
                let result = start_discovery(&connection).await;
                let _ = reply.send(result).await;
                stop_discovery_after(connection.clone(), DISCOVERY_DURATION);
            }
            Command::SetPowered(enabled, reply) => {
                let _ = reply.send(set_powered_impl(&connection, enabled).await).await;
            }
            Command::Connect(address, reply) => {
                let _ = reply.send(connect_device(&connection, &address).await).await;
            }
            Command::Disconnect(address, reply) => {
                let _ = reply.send(disconnect_device(&connection, &address).await).await;
            }
            Command::Forget(address, reply) => {
                let _ = reply.send(forget_device(&connection, &address).await).await;
            }
        }
    }

    Ok(())
}

/// Stops discovery after `delay`, best-effort, so a scan never runs forever.
fn stop_discovery_after(connection: Connection, delay: Duration) {
    connection
        .executor()
        .spawn(
            {
                let connection = connection.clone();
                async move {
                    Timer::after(delay).await;
                    let _ = stop_discovery(&connection).await;
                }
            },
            "bluetooth-stop-discovery",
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

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

async fn managed_objects(connection: &Connection) -> zbus::Result<ManagedObjects> {
    let object_manager = proxy(connection, BLUEZ_SERVICE, ROOT_PATH, OBJECT_MANAGER_IFACE).await?;
    object_manager.call("GetManagedObjects", &()).await
}

fn get_string(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    props.get(key)?.clone().try_into().ok()
}

fn get_bool(props: &HashMap<String, OwnedValue>, key: &str) -> bool {
    props
        .get(key)
        .and_then(|value| value.clone().try_into().ok())
        .unwrap_or(false)
}

/// The first adapter BlueZ reports, if any.
async fn find_adapter_path(connection: &Connection) -> Option<OwnedObjectPath> {
    let objects = managed_objects(connection).await.ok()?;
    objects
        .into_iter()
        .find(|(_, interfaces)| interfaces.contains_key(ADAPTER_IFACE))
        .map(|(path, _)| path)
}

/// The object path of the device with this address, if BlueZ currently knows
/// about one. Re-resolved on every command instead of cached, so a device
/// removed and re-discovered between actions is still found.
async fn find_device_path(connection: &Connection, address: &str) -> Option<OwnedObjectPath> {
    let objects = managed_objects(connection).await.ok()?;
    objects.into_iter().find_map(|(path, interfaces)| {
        let props = interfaces.get(DEVICE_IFACE)?;
        (get_string(props, "Address").as_deref() == Some(address)).then_some(path)
    })
}

/// Queries every device BlueZ currently knows about (paired or freshly
/// discovered) and the first adapter's power state.
async fn build_snapshot(connection: &Connection) -> Snapshot {
    let objects = match managed_objects(connection).await {
        Ok(objects) => objects,
        Err(err) => {
            return Snapshot {
                error: Some(err.to_string()),
                ..Default::default()
            };
        }
    };

    let mut adapter_present = false;
    let mut powered = false;
    let mut devices = Vec::new();

    for interfaces in objects.values() {
        if let Some(props) = interfaces.get(ADAPTER_IFACE)
            && !adapter_present
        {
            adapter_present = true;
            powered = get_bool(props, "Powered");
        }

        if let Some(props) = interfaces.get(DEVICE_IFACE) {
            let Some(address) = get_string(props, "Address") else {
                continue;
            };
            let name = get_string(props, "Alias")
                .or_else(|| get_string(props, "Name"))
                .unwrap_or_else(|| address.clone());

            devices.push(Device {
                address,
                name,
                paired: get_bool(props, "Paired"),
                connected: get_bool(props, "Connected"),
                trusted: get_bool(props, "Trusted"),
            });
        }
    }

    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Snapshot {
        powered,
        adapter_present,
        devices,
        error: None,
    }
}

async fn set_powered_impl(connection: &Connection, enabled: bool) -> Result<(), String> {
    let adapter_path = find_adapter_path(connection)
        .await
        .ok_or_else(|| "no Bluetooth adapter found".to_string())?;
    let adapter = proxy(connection, BLUEZ_SERVICE, adapter_path.as_str(), ADAPTER_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    adapter
        .set_property("Powered", enabled)
        .await
        .map_err(|err| err.to_string())
}

async fn start_discovery(connection: &Connection) -> Result<(), String> {
    let adapter_path = find_adapter_path(connection)
        .await
        .ok_or_else(|| "no Bluetooth adapter found".to_string())?;
    let adapter = proxy(connection, BLUEZ_SERVICE, adapter_path.as_str(), ADAPTER_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    adapter
        .call::<_, _, ()>("StartDiscovery", &())
        .await
        .map_err(|err| err.to_string())
}

/// Best-effort: a scan that already stopped itself (or never started) is not
/// an error here, since this runs unconditionally after every rescan.
async fn stop_discovery(connection: &Connection) -> Result<(), String> {
    let Some(adapter_path) = find_adapter_path(connection).await else {
        return Ok(());
    };
    let Ok(adapter) = proxy(connection, BLUEZ_SERVICE, adapter_path.as_str(), ADAPTER_IFACE).await
    else {
        return Ok(());
    };
    let _ = adapter.call::<_, _, ()>("StopDiscovery", &()).await;
    Ok(())
}

async fn connect_device(connection: &Connection, address: &str) -> Result<(), String> {
    let path = find_device_path(connection, address)
        .await
        .ok_or_else(|| "device is no longer available".to_string())?;
    let device = proxy(connection, BLUEZ_SERVICE, path.as_str(), DEVICE_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    device
        .call::<_, _, ()>("Connect", &())
        .await
        .map_err(|err| err.to_string())
}

async fn disconnect_device(connection: &Connection, address: &str) -> Result<(), String> {
    let path = find_device_path(connection, address)
        .await
        .ok_or_else(|| "device is no longer available".to_string())?;
    let device = proxy(connection, BLUEZ_SERVICE, path.as_str(), DEVICE_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    device
        .call::<_, _, ()>("Disconnect", &())
        .await
        .map_err(|err| err.to_string())
}

async fn forget_device(connection: &Connection, address: &str) -> Result<(), String> {
    let device_path = find_device_path(connection, address)
        .await
        .ok_or_else(|| "device is no longer available".to_string())?;
    let adapter_path = find_adapter_path(connection)
        .await
        .ok_or_else(|| "no Bluetooth adapter found".to_string())?;
    let adapter = proxy(connection, BLUEZ_SERVICE, adapter_path.as_str(), ADAPTER_IFACE)
        .await
        .map_err(|err| err.to_string())?;
    adapter
        .call::<_, _, ()>("RemoveDevice", &(device_path,))
        .await
        .map_err(|err| err.to_string())
}
