//! Read-only, event-driven graph cache for the AGC control thread.
//! No capture, timer, subprocess or volume write occurs on this PipeWire loop.
//! Volume writes stay with WirePlumber (wpctl), preserving ALSA route/mixer
//! policy; the volume and mute WirePlumber leaves on each microphone are read
//! back from the node's `Props` here, as `wpctl get-volume` reports them.
use super::sources::{CHAIN_NODES, Source, is_virtual_source};
use crate::pipeline::EC_SOURCE_NAME;
use pipewire as pw;
use pw::spa::{
    param::ParamType,
    pod::{Pod, Value, ValueArray, deserialize::PodDeserializer},
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Keep listeners and proxies on their owning thread; drop the listener first.
type Metadata = (pw::metadata::MetadataListener, pw::metadata::Metadata);
type Microphone = (pw::node::NodeListener, pw::node::Node);

#[derive(Default)]
struct State {
    ready: bool,
    cookie: Option<u32>,
    nodes: BTreeMap<u32, (Source, bool)>,
    links: BTreeMap<u32, (u32, u32)>,
    defaults: BTreeMap<u32, Option<String>>,
    /// `wpctl` volume and mute of each hardware source, from its `Props`.
    volumes: BTreeMap<u32, (f32, bool)>,
    /// The `node.name` of the microphone this watch actuates; the default
    /// microphone while `None`.
    target: Option<String>,
}

/// The cache, and what wakes whoever waits on it.
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn touch(&self) {
        self.changed.notify_all();
        (self.on_change)();
    }
}
impl State {
    fn named(&self, name: &str) -> Option<Source> {
        if !self.ready {
            return None;
        }
        let mut matches = self.nodes.values().filter(|(s, _)| s.node_name == name);
        let (source, _) = matches.next()?;
        if matches.next().is_some() || source.object_serial.is_none() {
            return None;
        }
        let mut source = source.clone();
        source.core_cookie = Some(self.cookie?);
        Some(source)
    }
    fn actuated(&self) -> Option<Source> {
        let name = match &self.target {
            Some(target) => target.as_str(),
            None if self.defaults.len() == 1 => self.defaults.values().next()?.as_deref()?,
            None => return None,
        };
        let source = self.named(name)?;
        self.nodes
            .get(&source.node_id)
            .filter(|(_, hardware)| *hardware)?;
        Some(source)
    }
    fn has_consumer(&self) -> bool {
        self.ready
            && self.links.values().any(|(output, input)| {
                let Some((source, hardware)) = self.nodes.get(output) else {
                    return false;
                };
                let Some((consumer, _)) = self.nodes.get(input) else {
                    return false;
                };
                (*hardware || source.node_name == EC_SOURCE_NAME)
                    && !CHAIN_NODES.contains(&consumer.node_name.as_str())
            })
    }
}

pub(crate) struct SourceWatch {
    shared: Arc<Shared>,
    stop: pw::channel::Sender<()>,
    worker: Option<JoinHandle<()>>,
}
impl SourceWatch {
    /// Connect and require the first complete reading within two seconds, for
    /// one-off users such as calibration, actuating the microphone named
    /// `microphone`, or the default one.
    pub(crate) fn start(microphone: Option<&str>) -> Result<Self, String> {
        let watch = Self::connect(|| {})?;
        let ready = watch.shared.state.lock().is_ok_and(|mut state| {
            state.target = microphone.map(str::to_owned);
            state.ready
        });
        if ready {
            Ok(watch)
        } else {
            Err("PipeWire graph initialization timed out or failed".into())
        }
    }

    /// Whether the connection behind this watch is still being served.
    pub(crate) fn is_alive(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    /// Connect, and give the first reading up to two seconds; a reading that is
    /// late is not a failure while the connection is alive.
    ///
    /// For a daemon that keeps the watch. Dropping it on every failed attempt
    /// and connecting again two seconds later, while WirePlumber is starting,
    /// leaves WirePlumber announcing no change of the `default` metadata to any
    /// client for the rest of its life: the desktop's sound card, `pactl
    /// subscribe` and `pw-metadata -m` all keep the old default output. In four
    /// WirePlumber restarts with such a client running, no session had change
    /// events; in three without it, all three had them.
    ///
    /// `on_change` runs on the watch's own thread after every change to the
    /// cache, so a caller can block until there is something to look at.
    pub(crate) fn connect(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            on_change: Box::new(on_change),
        });
        let (stop, receiver) = pw::channel::channel();
        let worker_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("agc-source-watch".into())
            .spawn(move || {
                // Also invalidates the cache on panic while unwinding this worker.
                struct Invalidate(Arc<Shared>);
                impl Drop for Invalidate {
                    fn drop(&mut self) {
                        if let Ok(mut s) = self.0.state.lock() {
                            s.ready = false;
                        }
                        self.0.touch();
                    }
                }
                let _guard = Invalidate(worker_shared.clone());
                if let Err(error) = serve(&worker_shared, receiver) {
                    log::debug!("AGC graph watch: {error}");
                }
            })
            .map_err(|e| e.to_string())?;
        let watch = Self {
            shared,
            stop,
            worker: Some(worker),
        };
        if watch
            .wait_for(Duration::from_secs(2), |s| s.ready.then_some(()))
            .is_none()
            && !watch.is_alive()
        {
            return Err("PipeWire graph initialization failed".into());
        }
        Ok(watch)
    }

    /// Block until `ready` holds for the cache or `timeout` passes, and return
    /// what it held. The worker wakes this on every change, and on exit.
    fn wait_for<T>(&self, timeout: Duration, ready: impl Fn(&State) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock().ok()?;
        loop {
            if let Some(found) = ready(&state) {
                return Some(found);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            if !self.is_alive() {
                return None;
            }
            state = self.shared.changed.wait_timeout(state, left).ok()?.0;
        }
    }

    /// The hardware microphone this watch actuates: the one it was started
    /// for, else the default one.
    pub(crate) fn actuated(&self) -> Option<Source> {
        self.shared.state.lock().ok()?.actuated()
    }

    /// Volume (the `wpctl` fraction) and mute of `source`, while it is still
    /// the actuated microphone of this graph generation.
    pub(crate) fn volume_and_mute(&self, source: &Source) -> Option<(f32, bool)> {
        let state = self.shared.state.lock().ok()?;
        state
            .actuated()
            .filter(|current| source.same_generation(current))?;
        state.volumes.get(&source.node_id).copied()
    }

    /// Wait up to `timeout` for `source` to report `volume`, after a write, and
    /// return what it reports by then.
    pub(crate) fn settled_volume(
        &self,
        source: &Source,
        volume: f32,
        timeout: Duration,
    ) -> Option<(f32, bool)> {
        self.wait_for(timeout, |state| {
            let reading = state.volumes.get(&source.node_id).copied()?;
            ((reading.0 - volume).abs() < 0.005 || reading.1).then_some(reading)
        })
        .or_else(|| self.volume_and_mute(source))
    }
    /// Wait up to `timeout` for `source` to report a volume: its `Props`
    /// arrive after the graph reading [`Self::start`] waits for.
    pub(crate) fn wait_for_volume(&self, source: &Source, timeout: Duration) {
        self.wait_for(timeout, |state| state.volumes.get(&source.node_id).copied());
    }
    pub(crate) fn is_current(&self, source: &Source) -> bool {
        self.actuated().is_some_and(|s| source.same_generation(&s))
    }
    /// The node to meter `hardware` through: itself, of the same generation,
    /// as its graph runs in its converter (or the canceller's that takes its
    /// recorders).
    pub(crate) fn meter_source(&self, hardware: &Source) -> Option<Source> {
        let state = self.shared.state.lock().ok()?;
        if !hardware.same_generation(&state.actuated()?) {
            return None;
        }
        state.named(&hardware.node_name)
    }
    pub(crate) fn has_consumer(&self) -> bool {
        self.shared.state.lock().is_ok_and(|s| s.has_consumer())
    }
}
impl Drop for SourceWatch {
    fn drop(&mut self) {
        let _ = self.stop.send(()); // one shutdown message; no periodic wake-up
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(shared: &Arc<Shared>, stop: pw::channel::Receiver<()>) -> Result<(), String> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(|e| e.to_string())?;
    let _stop = stop.attach(main_loop.loop_(), {
        let quit = main_loop.downgrade();
        move |()| {
            if let Some(main_loop) = quit.upgrade() {
                main_loop.quit();
            }
        }
    });
    let context = pw::context::ContextRc::new(&main_loop, None).map_err(|e| e.to_string())?;
    let core = context.connect_rc(None).map_err(|e| e.to_string())?;
    let registry = core.get_registry_rc().map_err(|e| e.to_string())?;
    let boot = Rc::new(RefCell::new(None));
    let _core = watch_core(&core, &boot, shared, &main_loop);
    let binder = Binder {
        registry: registry.clone(),
        core: core.clone(),
        boot: boot.clone(),
        metadata: Rc::new(RefCell::new(BTreeMap::new())),
        microphones: Rc::new(RefCell::new(BTreeMap::new())),
    };
    let _registry = follow_registry(binder, shared, &main_loop);
    *boot.borrow_mut() = Some(core.sync(0).map_err(|e| e.to_string())?);
    main_loop.run();
    Ok(())
}

/// Keep the cache in step with the registry. A global that leaves the cached
/// view incomplete marks it not ready and quits the loop.
fn follow_registry(
    binder: Binder,
    shared: &Arc<Shared>,
    main_loop: &pw::main_loop::MainLoopRc,
) -> pw::registry::Listener {
    let registry = binder.registry.clone();
    let removed_meta = binder.metadata.clone();
    let removed_microphones = binder.microphones.clone();
    let added = shared.clone();
    let removed = shared.clone();
    let quit = main_loop.downgrade();
    registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else { return };
            let Some(healthy) = binder.cache_global(global, props, &added) else {
                return;
            };
            if !healthy {
                if let Ok(mut s) = added.state.lock() {
                    s.ready = false;
                }
                if let Some(m) = quit.upgrade() {
                    m.quit();
                }
            }
            added.touch();
        })
        .global_remove(move |id| {
            if let Ok(mut s) = removed.state.lock() {
                s.nodes.remove(&id);
                s.links.remove(&id);
                s.defaults.remove(&id);
                s.volumes.remove(&id);
            }
            removed_meta.borrow_mut().remove(&id);
            removed_microphones.borrow_mut().remove(&id);
            removed.touch();
        })
        .register()
}

/// What the registry listener binds proxies with, and the proxies it keeps.
struct Binder {
    registry: pw::registry::RegistryRc,
    core: pw::core::CoreRc,
    boot: Rc<RefCell<Option<pw::spa::utils::result::AsyncSeq>>>,
    metadata: Rc<RefCell<BTreeMap<u32, Metadata>>>,
    microphones: Rc<RefCell<BTreeMap<u32, Microphone>>>,
}

impl Binder {
    /// Cache a new global and bind what it needs. Every branch answers the
    /// same question, whether the cached view is still whole; `None` when the
    /// cache is poisoned.
    fn cache_global(
        &self,
        global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
        props: &pw::spa::utils::dict::DictRef,
        shared: &Arc<Shared>,
    ) -> Option<bool> {
        let mut s = shared.state.lock().ok()?;
        if global.type_ == pw::types::ObjectType::Node {
            let healthy = cache_node(&mut s, global.id, props);
            let hardware = s
                .nodes
                .get(&global.id)
                .is_some_and(|(_, hardware)| *hardware);
            drop(s); // never hold a cache mutex while binding a proxy
            if hardware {
                follow_volume(global, shared, &self.registry, &self.microphones);
            }
            Some(healthy)
        } else if global.type_ == pw::types::ObjectType::Link {
            Some(cache_link(&mut s, global.id, props))
        } else if global.type_ == pw::types::ObjectType::Metadata
            && props.get("metadata.name") == Some("default")
        {
            if s.defaults.len() >= 8 {
                return Some(false);
            }
            s.defaults.insert(global.id, None);
            s.ready = false;
            drop(s); // never hold a cache mutex while binding a proxy
            Some(bind_default_metadata(
                global,
                shared,
                &self.registry,
                &self.core,
                &self.boot,
                &self.metadata,
            ))
        } else {
            Some(true)
        }
    }
}

/// Bind a hardware source and keep its volume and mute in the cache. A node
/// that cannot be bound simply has no reading, which readers treat as a failed
/// readback.
fn follow_volume(
    global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
    shared: &Arc<Shared>,
    registry: &pw::registry::RegistryRc,
    store: &Rc<RefCell<BTreeMap<u32, Microphone>>>,
) {
    let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
        return;
    };
    let id = global.id;
    let owner = shared.clone();
    let listener = node
        .add_listener_local()
        .param(move |_, kind, _, _, pod| {
            if kind != ParamType::Props {
                return;
            }
            let Some(reading) = pod.and_then(volume_and_mute) else {
                return;
            };
            if let Ok(mut s) = owner.state.lock() {
                s.volumes.insert(id, reading);
            }
            owner.touch();
        })
        .register();
    node.subscribe_params(&[ParamType::Props]);
    store.borrow_mut().insert(id, (listener, node));
}

/// `wpctl get-volume` reports the cube root of the first channel volume.
fn volume_and_mute(pod: &Pod) -> Option<(f32, bool)> {
    let (_, Value::Object(object)) = PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?
    else {
        return None;
    };
    let mut volume = None;
    let mut mute = None;
    for property in object.properties {
        match (property.key, property.value) {
            (pw::spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v))) => {
                volume = v.first().map(|linear| linear.max(0.0).cbrt());
            }
            (pw::spa::sys::SPA_PROP_mute, Value::Bool(muted)) => mute = Some(muted),
            _ => {}
        }
    }
    Some((volume.filter(|v| v.is_finite())?, mute?))
}

/// Follow the core itself: its cookie identifies this graph generation, its
/// `done` for our boot sequence is what makes the cache readable, and any error
/// means a subscription failed, which leaves the view incomplete.
fn watch_core(
    core: &pw::core::CoreRc,
    boot: &Rc<RefCell<Option<pw::spa::utils::result::AsyncSeq>>>,
    shared: &Arc<Shared>,
    main_loop: &pw::main_loop::MainLoopRc,
) -> pw::core::Listener {
    let done_boot = boot.clone();
    let info_state = shared.clone();
    let done_state = shared.clone();
    let error_state = shared.clone();
    let quit = main_loop.downgrade();
    core.add_listener_local()
        .info(move |info| {
            if let Ok(mut s) = info_state.state.lock() {
                s.cookie = Some(info.cookie());
            }
        })
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE
                && *done_boot.borrow() == Some(seq)
                && let Ok(mut s) = done_state.state.lock()
            {
                s.ready = true;
                drop(s);
                done_state.touch();
            }
        })
        .error(move |_, _, _, _| {
            // Any failed subscription makes our view incomplete: fail closed.
            if let Ok(mut s) = error_state.state.lock() {
                s.ready = false;
            }
            if let Some(main_loop) = quit.upgrade() {
                main_loop.quit();
            }
        })
        .register()
}

/// Cache one node global. Returns false when the cache already holds its cap:
/// a truncated view is a torn view, and the caller fails closed rather than
/// answering questions from half a graph.
fn cache_node(s: &mut State, id: u32, props: &pw::spa::utils::dict::DictRef) -> bool {
    if s.nodes.len() >= 4096 {
        return false;
    }
    let Some(name) = props
        .get("node.name")
        .filter(|n| !n.is_empty() && n.len() <= 4096)
    else {
        return true; // a node without a usable name is not an error, just not ours
    };
    let hardware = props.get("media.class") == Some("Audio/Source") && !is_virtual_source(name);
    s.nodes.insert(
        id,
        (
            Source {
                node_id: id,
                node_name: name.into(),
                description: props
                    .get("node.description")
                    .unwrap_or(name)
                    .chars()
                    .take(4096)
                    .collect(),
                object_serial: props
                    .get("object.serial")
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(|n| n.to_string()),
                core_cookie: None,
            },
            hardware,
        ),
    );
    true
}

/// Cache one link global, under the same cap rule as `cache_node`.
fn cache_link(s: &mut State, id: u32, props: &pw::spa::utils::dict::DictRef) -> bool {
    if s.links.len() >= 16384 {
        return false;
    }
    let output = props.get("link.output.node").and_then(|n| n.parse().ok());
    let input = props.get("link.input.node").and_then(|n| n.parse().ok());
    if let (Some(output), Some(input)) = (output, input) {
        s.links.insert(id, (output, input));
    }
    true
}

/// Bind the default-metadata object and follow `default.audio.source` on it.
/// Returns false if binding or the follow-up sync fails, which leaves the cache
/// unable to name a default and so must fail closed.
///
/// Binding happens while processing registry globals, AFTER the initial sync
/// request. The extra sync waits for metadata's own initial properties rather
/// than exposing an apparently ready but incomplete default.
fn bind_default_metadata(
    global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
    state: &Arc<Shared>,
    registry: &pw::registry::RegistryRc,
    core: &pw::core::CoreRc,
    boot: &Rc<RefCell<Option<pw::spa::utils::result::AsyncSeq>>>,
    store: &Rc<RefCell<BTreeMap<u32, Metadata>>>,
) -> bool {
    let Ok(proxy) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return false;
    };
    let id = global.id;
    let owner = state.clone();
    let listener = proxy
        .add_listener_local()
        .property(move |subject, key, _, value| {
            if subject == 0
                && (key.is_none() || key == Some("default.audio.source"))
                && let Ok(mut s) = owner.state.lock()
            {
                let name = if key.is_none() {
                    None
                } else {
                    value.and_then(metadata_name)
                };
                s.defaults.insert(id, name);
                drop(s);
                owner.touch();
            }
            0
        })
        .register();
    store.borrow_mut().insert(id, (listener, proxy));
    let Ok(sequence) = core.sync(0) else {
        return false;
    };
    *boot.borrow_mut() = Some(sequence);
    true
}

fn metadata_name(text: &str) -> Option<String> {
    if text.len() > 8192 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value
        .get("name")?
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(id: u32, name: &str) -> Source {
        Source {
            node_id: id,
            node_name: name.into(),
            description: name.into(),
            object_serial: Some(id.to_string()),
            core_cookie: None,
        }
    }
    #[test]
    fn cache_refuses_ambiguous_or_recycled_state() {
        let mut s = State {
            ready: true,
            cookie: Some(10),
            ..State::default()
        };
        s.nodes.insert(1, (source(1, "mic"), true));
        s.defaults.insert(2, Some("mic".into()));
        let before = s.actuated().unwrap();
        s.cookie = Some(11);
        assert!(!before.same_generation(&s.actuated().unwrap()));
        s.defaults.insert(3, Some("mic".into()));
        assert!(s.actuated().is_none());
        s.defaults.remove(&3);
        s.nodes.insert(4, (source(4, "mic"), true));
        assert!(s.actuated().is_none());
    }
    #[test]
    fn named_microphone_actuated_over_default() {
        let mut s = State {
            ready: true,
            cookie: Some(10),
            target: Some("usb".into()),
            ..State::default()
        };
        s.nodes.insert(1, (source(1, "mic"), true));
        s.defaults.insert(2, Some("mic".into()));
        assert!(s.actuated().is_none());
        s.nodes.insert(3, (source(3, "usb"), false));
        assert!(s.actuated().is_none());
        s.nodes.insert(3, (source(3, "usb"), true));
        assert_eq!(s.actuated().unwrap().node_id, 3);
        s.defaults.insert(4, Some("usb".into()));
        assert_eq!(s.actuated().unwrap().node_id, 3);
    }
    #[test]
    fn own_meter_never_counts_as_demand() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        s.nodes.insert(1, (source(1, "alsa_input.mic"), true));
        s.nodes.insert(
            2,
            (
                source(2, crate::services::audio_monitor::METER_NODE_NAME),
                false,
            ),
        );
        s.links.insert(3, (1, 2));
        assert!(!s.has_consumer());
        s.nodes.insert(4, (source(4, "Firefox"), false));
        s.links.insert(5, (1, 4));
        assert!(s.has_consumer());
        s.ready = false;
        assert!(!s.has_consumer());
    }
    #[test]
    fn bad_metadata_never_selects_microphone() {
        assert_eq!(metadata_name(r#"{"name":"mic"}"#), Some("mic".into()));
        for text in ["null", "[]", "{", r#"{"name":""}"#] {
            assert!(metadata_name(text).is_none());
        }
    }
}
