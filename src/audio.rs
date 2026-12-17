//! Watches PipeWire audio sinks/sources and reports the default sink's volume,
//! plus a request/reply surface for the volume-mixer panel (listing devices,
//! switching the default, and setting a node's volume).
//!
//! Changing the volume with `wpctl` (or anything else) does not create or remove
//! a global object, so it never shows up as a registry `global` event. Instead it
//! updates the `Props` parameter of the sink node, which we subscribe to here.
//!
//! PipeWire objects are not `Send`, so the whole client lives on a dedicated
//! thread. The compact indicator's percentage is fanned out to subscribers over
//! `async_channel`s, exactly like `battery.rs`/`network.rs`. The mixer panel
//! instead needs request/reply access to live PipeWire state (the node list,
//! the bound `Metadata` proxy), which can only be touched from the PipeWire
//! thread itself; `pipewire::channel` (a separate primitive from
//! `async_channel`, built for exactly this) wakes the thread's main loop with
//! each [`MixerCommand`], mirroring `network.rs`'s command-channel shape but
//! driven by PipeWire's loop instead of `zbus::block_on`.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use pipewire as pw;
use pw::registry::{GlobalObject, RegistryWeak};
use pw::spa::param::ParamType;
use pw::spa::pod::deserialize::PodDeserializer;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{Object, Pod, Property, PropertyFlags, Value, ValueArray};
use pw::spa::utils::SpaTypes;
use pw::spa::utils::dict::DictRef;
use pw::types::ObjectType;

/// `SPA_PROP_channelVolumes`: the per-channel linear volumes inside a `Props`
/// parameter.
const SPA_PROP_CHANNEL_VOLUMES: u32 = 65544;

/// `SPA_PROP_mute`: the mute flag inside a `Props` parameter.
const SPA_PROP_MUTE: u32 = 65540;

/// State of the default sink, as reported to subscribers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Volume {
    /// Unmuted, at this percentage (`0..=100`).
    Percent(u8),
    /// Muted.
    Muted,
}

/// Which kind of audio node a [`AudioNode`] describes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeKind {
    Sink,
    Source,
}

/// One sink or source the mixer panel can show, with its current state.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioNode {
    /// `node.name`; the stable key used to address this node in a command.
    pub name: String,
    /// `node.description` (falls back to `node.name` when absent), for
    /// display.
    pub description: String,
    pub volume: Volume,
    pub is_default: bool,
}

/// The mixer panel's whole picture of the system, rebuilt on every request.
#[derive(Clone, Debug, Default)]
pub struct MixerSnapshot {
    /// Default device first, then by description.
    pub sinks: Vec<AudioNode>,
    pub sources: Vec<AudioNode>,
}

/// Subscribers that want the latest default-sink volume, fanned out from the
/// watcher thread.
type Subscribers = Arc<Mutex<Vec<async_channel::Sender<Volume>>>>;

/// The lazily-started watcher is shared by every subscriber (one per window).
static SUBSCRIBERS: OnceLock<Subscribers> = OnceLock::new();

/// Sends [`MixerCommand`]s into the PipeWire thread. Set once, alongside
/// `SUBSCRIBERS`, when the watcher starts.
static MIXER_COMMANDS: OnceLock<pw::channel::Sender<MixerCommand>> = OnceLock::new();

enum MixerCommand {
    Snapshot(async_channel::Sender<MixerSnapshot>),
    SetDefaultSink(String, async_channel::Sender<Result<(), String>>),
    SetDefaultSource(String, async_channel::Sender<Result<(), String>>),
    SetVolume(String, u8, async_channel::Sender<Result<(), String>>),
}

/// Starts the PipeWire watcher thread on first use. Idempotent.
fn ensure_watcher() {
    SUBSCRIBERS.get_or_init(|| {
        let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
        let watcher_subscribers = subscribers.clone();
        let (pw_sender, pw_receiver) = pw::channel::channel::<MixerCommand>();
        let _ = MIXER_COMMANDS.set(pw_sender);

        thread::Builder::new()
            .name("pipewire-volume".to_string())
            .spawn(move || {
                if let Err(err) = watch(&watcher_subscribers, pw_receiver) {
                    eprintln!("pipewire volume watcher stopped: {err}");
                }
            })
            .ok();
        subscribers
    });
}

/// Subscribes to default-sink changes (volume percentage or mute).
///
/// The PipeWire watcher is started on the first call and lives for the lifetime
/// of the process.
pub fn subscribe() -> async_channel::Receiver<Volume> {
    ensure_watcher();
    let (sender, receiver) = async_channel::unbounded();
    if let Some(subscribers) = SUBSCRIBERS.get() {
        crate::sync::lock(subscribers).push(sender);
    }
    receiver
}

fn send_mixer_command(command: MixerCommand) {
    ensure_watcher();
    if let Some(sender) = MIXER_COMMANDS.get() {
        let _ = sender.send(command);
    }
}

/// Requests a fresh look at every sink/source PipeWire currently knows about.
pub fn mixer_snapshot() -> async_channel::Receiver<MixerSnapshot> {
    let (reply, receiver) = async_channel::bounded(1);
    send_mixer_command(MixerCommand::Snapshot(reply));
    receiver
}

/// Switches the default output device.
pub fn set_default_sink(name: String) -> async_channel::Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send_mixer_command(MixerCommand::SetDefaultSink(name, reply));
    receiver
}

/// Switches the default input device.
pub fn set_default_source(name: String) -> async_channel::Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send_mixer_command(MixerCommand::SetDefaultSource(name, reply));
    receiver
}

/// Sets a node's volume to `percent` (`0..=100`), uniformly across its
/// channels.
pub fn set_volume(name: String, percent: u8) -> async_channel::Receiver<Result<(), String>> {
    let (reply, receiver) = async_channel::bounded(1);
    send_mixer_command(MixerCommand::SetVolume(name, percent, reply));
    receiver
}

/// A bound sink/source node and the state last read from its `Props`.
struct NodeState {
    /// The registry global id this node was bound from, so it can be dropped
    /// from `Volumes::by_name` again on `global_remove` (e.g. unplugging a USB
    /// headset).
    id: u32,
    kind: NodeKind,
    description: String,
    volume: Volume,
    /// Channel count last seen in a `Props` update; a volume request for this
    /// node is sent uniformly across this many channels. Defaults to 2
    /// (stereo) before the first `Props` event arrives.
    channels: usize,
    node: Rc<pw::node::Node>,
}

/// The state the watcher builds up as globals arrive: the default sink and
/// source, every known node, and the bound `default` metadata object used to
/// change which is default.
struct Volumes {
    subscribers: Subscribers,
    default_sink: Option<String>,
    default_source: Option<String>,
    by_name: HashMap<String, NodeState>,
    metadata: Option<Rc<pw::metadata::Metadata>>,
    last_sent: Option<Volume>,
}

impl Volumes {
    fn new(subscribers: Subscribers) -> Self {
        Self {
            subscribers,
            default_sink: None,
            default_source: None,
            by_name: HashMap::new(),
            metadata: None,
            last_sent: None,
        }
    }

    /// Publishes `volume` to every live subscriber, skipping repeats.
    fn report(&mut self, volume: Volume) {
        if self.last_sent == Some(volume) {
            return;
        }
        self.last_sent = Some(volume);

        let mut subscribers = crate::sync::lock(&self.subscribers);
        // Windows can be re-created, so drop subscribers whose receiver is gone.
        subscribers.retain(|sender| !sender.is_closed());
        for sender in subscribers.iter() {
            // Only fails if the receiver is dropped between the prune and here.
            let _ = sender.try_send(volume);
        }
    }

    /// Records the default sink and reports its volume if we already know it.
    fn set_default_sink(&mut self, name: String) {
        self.default_sink = Some(name.clone());
        if let Some(state) = self.by_name.get(&name) {
            self.report(state.volume);
        }
    }

    /// Records the default source. Unlike the sink, nothing about the compact
    /// indicator depends on this.
    fn set_default_source(&mut self, name: String) {
        self.default_source = Some(name);
    }

    /// Registers a newly bound node, once, the first time its global is seen.
    fn register_node(&mut self, id: u32, name: String, kind: NodeKind, description: String, node: Rc<pw::node::Node>) {
        self.by_name.entry(name).or_insert(NodeState {
            id,
            kind,
            description,
            volume: Volume::Percent(100),
            channels: 2,
            node,
        });
    }

    /// Records a node's latest `Props` reading, reporting it when that node is
    /// the default sink.
    fn set_state(&mut self, name: &str, volume: Volume, channels: usize) {
        if let Some(state) = self.by_name.get_mut(name) {
            state.volume = volume;
            state.channels = channels.max(1);
        }
        if self.default_sink.as_deref() == Some(name) {
            self.report(volume);
        }
    }

    /// Drops every node bound from `id`, which has just been removed.
    fn remove_node(&mut self, id: u32) {
        self.by_name.retain(|_, state| state.id != id);
    }
}

/// Proxies and listeners have to stay alive for the events to keep arriving.
type KeepAlive = Rc<RefCell<HashMap<u32, Vec<Box<dyn Any>>>>>;

/// Connects to PipeWire, reports the default sink's volume, and answers mixer
/// commands until the thread is torn down at process exit.
fn watch(subscribers: &Subscribers, pw_receiver: pw::channel::Receiver<MixerCommand>) -> Result<(), pw::Error> {
    pw::init();

    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let volumes = Rc::new(RefCell::new(Volumes::new(subscribers.clone())));
    let keep_alive: KeepAlive = Rc::new(RefCell::new(HashMap::new()));

    let registry_weak = registry.downgrade();
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let volumes = volumes.clone();
            let keep_alive = keep_alive.clone();
            move |global| on_global(global, &registry_weak, &volumes, &keep_alive)
        })
        .global_remove({
            let keep_alive = keep_alive.clone();
            let volumes = volumes.clone();
            move |id| {
                keep_alive.borrow_mut().remove(&id);
                volumes.borrow_mut().remove_node(id);
            }
        })
        .register();

    // Kept alive for the duration of the loop; dropping it would detach the
    // receiver and silently stop the mixer panel from working.
    let _command_receiver = pw_receiver.attach(main_loop.loop_(), {
        let volumes = volumes.clone();
        move |command| handle_mixer_command(command, &volumes)
    });

    main_loop.run();
    Ok(())
}

fn handle_mixer_command(command: MixerCommand, volumes: &Rc<RefCell<Volumes>>) {
    match command {
        MixerCommand::Snapshot(reply) => {
            let snapshot = build_mixer_snapshot(&volumes.borrow());
            let _ = reply.try_send(snapshot);
        }
        MixerCommand::SetDefaultSink(name, reply) => {
            let result = set_default(volumes, "default.audio.sink", &name);
            let _ = reply.try_send(result);
        }
        MixerCommand::SetDefaultSource(name, reply) => {
            let result = set_default(volumes, "default.audio.source", &name);
            let _ = reply.try_send(result);
        }
        MixerCommand::SetVolume(name, percent, reply) => {
            let result = apply_volume(volumes, &name, percent);
            let _ = reply.try_send(result);
        }
    }
}

/// Builds the mixer panel's view of the system from the watcher's live state.
fn build_mixer_snapshot(volumes: &Volumes) -> MixerSnapshot {
    let mut snapshot = MixerSnapshot::default();

    for (name, state) in &volumes.by_name {
        let is_default = match state.kind {
            NodeKind::Sink => volumes.default_sink.as_deref() == Some(name.as_str()),
            NodeKind::Source => volumes.default_source.as_deref() == Some(name.as_str()),
        };
        let entry = AudioNode {
            name: name.clone(),
            description: state.description.clone(),
            volume: state.volume,
            is_default,
        };
        match state.kind {
            NodeKind::Sink => snapshot.sinks.push(entry),
            NodeKind::Source => snapshot.sources.push(entry),
        }
    }

    let by_default_then_name = |a: &AudioNode, b: &AudioNode| {
        b.is_default
            .cmp(&a.is_default)
            .then(a.description.to_lowercase().cmp(&b.description.to_lowercase()))
    };
    snapshot.sinks.sort_by(by_default_then_name);
    snapshot.sources.sort_by(by_default_then_name);

    snapshot
}

/// Asks PipeWire's `default` metadata object to switch which node is default.
///
/// This only sends the request; our own `default.audio.sink`/
/// `default.audio.source` property listener is what actually updates
/// `Volumes` once PipeWire confirms the change, same as how a `wpctl`
/// invocation from outside the shell is picked up.
fn set_default(volumes: &Rc<RefCell<Volumes>>, key: &str, name: &str) -> Result<(), String> {
    let metadata = volumes
        .borrow()
        .metadata
        .clone()
        .ok_or_else(|| "PipeWire metadata unavailable".to_string())?;
    let value = format!("{{\"name\":\"{name}\"}}");
    metadata.set_property(0, key, Some("Spa:String:JSON"), Some(&value));
    Ok(())
}

/// Sets `name`'s volume to `percent`, applied uniformly across every channel
/// last reported for that node.
fn apply_volume(volumes: &Rc<RefCell<Volumes>>, name: &str, percent: u8) -> Result<(), String> {
    let (node, channels) = {
        let volumes = volumes.borrow();
        let state = volumes
            .by_name
            .get(name)
            .ok_or_else(|| "device is no longer available".to_string())?;
        (state.node.clone(), state.channels)
    };

    // Inverse of `volume_state`'s display conversion, so setting 50% here and
    // reading it back both agree with `wpctl`.
    let linear = (f32::from(percent) / 100.0).clamp(0.0, 1.0).powi(3);
    let bytes = channel_volumes_pod(linear, channels)
        .ok_or_else(|| "couldn't build volume request".to_string())?;
    let pod = Pod::from_bytes(&bytes).ok_or_else(|| "couldn't build volume request".to_string())?;
    node.set_param(ParamType::Props, 0, pod);
    Ok(())
}

/// Serializes a `Props` pod setting `SPA_PROP_CHANNEL_VOLUMES` to `linear`,
/// repeated across `channels` channels.
fn channel_volumes_pod(linear: f32, channels: usize) -> Option<Vec<u8>> {
    let value = Value::Object(Object {
        type_: SpaTypes::ObjectParamProps.as_raw(),
        id: ParamType::Props.as_raw(),
        properties: vec![Property {
            key: SPA_PROP_CHANNEL_VOLUMES,
            flags: PropertyFlags::empty(),
            value: Value::ValueArray(ValueArray::Float(vec![linear; channels.max(1)])),
        }],
    });

    let (cursor, _len) = PodSerializer::serialize(Cursor::new(Vec::new()), &value).ok()?;
    Some(cursor.into_inner())
}

fn on_global(
    global: &GlobalObject<&DictRef>,
    registry_weak: &RegistryWeak,
    volumes: &Rc<RefCell<Volumes>>,
    keep_alive: &KeepAlive,
) {
    let Some(registry) = registry_weak.upgrade() else {
        return;
    };

    match global.type_ {
        // The `default` metadata tells us which sink/source `wpctl` targets;
        // it is replayed on bind, so we learn the current defaults
        // immediately. The bound proxy is also kept in `Volumes` so the mixer
        // panel can request a change later.
        ObjectType::Metadata => {
            if global.props.and_then(|props| props.get("metadata.name")) != Some("default") {
                return;
            }

            let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
                return;
            };
            let metadata = Rc::new(metadata);
            let listener = metadata
                .add_listener_local()
                .property({
                    let volumes = volumes.clone();
                    move |_subject, key, _type, value| {
                        match key {
                            Some("default.audio.sink") => {
                                if let Some(name) = value.and_then(parse_node_name) {
                                    volumes.borrow_mut().set_default_sink(name);
                                }
                            }
                            Some("default.audio.source") => {
                                if let Some(name) = value.and_then(parse_node_name) {
                                    volumes.borrow_mut().set_default_source(name);
                                }
                            }
                            _ => {}
                        }
                        0
                    }
                })
                .register();

            volumes.borrow_mut().metadata = Some(metadata.clone());
            keep_alive
                .borrow_mut()
                .entry(global.id)
                .or_default()
                .extend([
                    Box::new(metadata) as Box<dyn Any>,
                    Box::new(listener) as Box<dyn Any>,
                ]);
        }
        // Every hardware sink or source is a node. Subscribe to its `Props`
        // and ask for the current value so we have a reading before the first
        // change.
        ObjectType::Node => {
            let props = global.props;
            let kind = match props.and_then(|props| props.get("media.class")) {
                Some("Audio/Sink") => NodeKind::Sink,
                Some("Audio/Source") => NodeKind::Source,
                _ => return,
            };
            let Some(node_name) = props
                .and_then(|props| props.get("node.name"))
                .map(str::to_string)
            else {
                return;
            };
            let description = props
                .and_then(|props| props.get("node.description"))
                .map(str::to_string)
                .unwrap_or_else(|| node_name.clone());

            let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
                return;
            };
            let node = Rc::new(node);
            node.subscribe_params(&[ParamType::Props]);

            volumes
                .borrow_mut()
                .register_node(global.id, node_name.clone(), kind, description, node.clone());

            let listener = node
                .add_listener_local()
                .param({
                    let volumes = volumes.clone();
                    let node_name = node_name.clone();
                    move |_seq, param_type, _index, _next, param| {
                        if param_type != ParamType::Props {
                            return;
                        }
                        // Enumeration and change events end with a `None` pod.
                        if let Some((volume, channels)) = param.and_then(volume_state) {
                            volumes.borrow_mut().set_state(&node_name, volume, channels);
                        }
                    }
                })
                .register();
            node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);

            keep_alive
                .borrow_mut()
                .entry(global.id)
                .or_default()
                .extend([
                    Box::new(node) as Box<dyn Any>,
                    Box::new(listener) as Box<dyn Any>,
                ]);
        }
        _ => {}
    }
}

/// Reads the mute flag and averaged channel volume from a `Props` pod, converting
/// the linear volume to the percentage `wpctl` displays. Also returns the
/// channel count, so a later volume request can be applied uniformly across
/// the same number of channels.
fn volume_state(pod: &Pod) -> Option<(Volume, usize)> {
    let (_, value) = PodDeserializer::deserialize_from::<Value>(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };

    let muted = object
        .properties
        .iter()
        .find(|prop| prop.key == SPA_PROP_MUTE)
        .is_some_and(|prop| prop.value == Value::Bool(true));

    let channels = object
        .properties
        .iter()
        .find(|prop| prop.key == SPA_PROP_CHANNEL_VOLUMES)?;
    let Value::ValueArray(ValueArray::Float(volumes)) = &channels.value else {
        return None;
    };
    if volumes.is_empty() {
        return None;
    }
    let channel_count = volumes.len();

    if muted {
        return Some((Volume::Muted, channel_count));
    }

    // PipeWire stores linear volumes; `wpctl` shows their cube root. Match it so
    // the island and `wpctl` agree.
    let average = volumes.iter().sum::<f32>() / volumes.len() as f32;
    let percent = (average.max(0.0).cbrt() * 100.0).round();
    Some((Volume::Percent(percent.clamp(0.0, 100.0) as u8), channel_count))
}

/// Extracts the node name from a metadata value like `{"name":"alsa_output..."}`.
fn parse_node_name(value: &str) -> Option<String> {
    let rest = value.split_once("\"name\"")?.1;
    let rest = rest.split_once(':')?.1.trim_start();
    let rest = rest.strip_prefix('"')?;
    let (name, _) = rest.split_once('"')?;
    Some(name.to_string())
}
