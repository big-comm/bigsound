// SPDX-License-Identifier: GPL-3.0-or-later
//! Following what nodes, cards and metadata say about themselves: each bound
//! proxy's events land in the graph being built.

// allow-noisy-log: diagnostics go through `log`; the program using the crate picks the level.

use std::cell::Cell;
use std::rc::Rc;

use pipewire as pw;
use pw::spa::param::{ParamInfoFlags, ParamType};
use pw::spa::pod::Pod;
use pw::spa::utils::dict::DictRef;

use super::{Building, Watched, read_device, read_node, with_metadata};
use crate::graph::{GlobalId, NodeState};
use crate::{bluetooth_codec, format, profile, route};

/// Follow a node's own level and format. Streams and virtual nodes keep their
/// level here; a node that belongs to a card keeps the one that matters on its
/// route instead, and [`Graph::volume_of`](crate::Graph::volume_of) knows which
/// to believe.
pub(super) fn watch_node(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
        return;
    };
    let id = global.id;
    let listener = node
        .add_listener_local()
        // **The registry global is not the node.** It carries a handful of
        // properties, and `card.profile.device`,
        // `application.*`, `target.object` and `stream.capture.sink` are not
        // among them. Reading identity from the global is how every stream ends
        // up belonging to nobody and every sink loses the route its volume is
        // on. The info event carries the lot.
        .info({
            let building = building.clone();
            let core = core.clone();
            move |info| read_node_info(&building, &core, id, info)
        })
        .param({
            let building = building.clone();
            let core = core.clone();
            move |_seq, kind, _index, _next, param| match (kind, param) {
                (ParamType::Props, Some(param)) => read_node_props(&building, &core, id, param),
                (ParamType::Format, Some(param)) => {
                    let format = format::format_from_pod(param);
                    if building.graph.borrow_mut().set_format(id, format) {
                        building.changed(&core);
                    }
                }
                _ => {}
            }
        })
        .register();
    // The level is asked for at once, so the reading published after this
    // burst carries it: every node marks `Props` readable. Both calls, and
    // neither is redundant: `subscribe_params` reports later changes,
    // `enum_params` is what delivers the value the object already has. The
    // format waits for the info event, which says whether it may be read.
    node.subscribe_params(&[ParamType::Props]);
    node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);
    building.watched.borrow_mut().insert(
        id,
        Watched::Node {
            _listener: listener,
            proxy: node,
            follows_format: Cell::new(false),
        },
    );
}

/// Follow the node's `Format` while the server lets anyone read it, and
/// never ask for it otherwise: a suspended device's format is write-only,
/// and asking anyway earns an error. The server answers a subscription with
/// the values the node already has (`node_subscribe_params` in PipeWire's
/// `impl-node.c`), then with every change of a readable one.
fn follow_format(
    building: &Building,
    core: &pw::core::CoreRc,
    id: GlobalId,
    info: &pw::node::NodeInfoRef,
) {
    let readable = info.params().iter().any(|param| {
        param.id() == ParamType::Format && param.flags().contains(ParamInfoFlags::READ)
    });
    // A format nobody may read is no format: the device stopped.
    if !readable && building.graph.borrow_mut().set_format(id, None) {
        building.changed(core);
    }
    let watched = building.watched.borrow();
    let Some(Watched::Node {
        proxy,
        follows_format,
        ..
    }) = watched.get(&id)
    else {
        return;
    };
    if follows_format.replace(readable) != readable {
        if readable {
            proxy.subscribe_params(&[ParamType::Props, ParamType::Format]);
        } else {
            proxy.subscribe_params(&[ParamType::Props]);
        }
    }
}

/// A node's info event: what it is doing, and everything it says about itself.
fn read_node_info(
    building: &Building,
    core: &pw::core::CoreRc,
    id: GlobalId,
    info: &pw::node::NodeInfoRef,
) {
    // What it is doing arrives in its own event, and separately from the
    // properties: the two masks are read one after the other and neither may
    // blank the other.
    if info.change_mask().contains(pw::node::NodeChangeMask::STATE) {
        let state = match info.state() {
            pw::node::NodeState::Running => NodeState::Running,
            pw::node::NodeState::Idle => NodeState::Idle,
            pw::node::NodeState::Suspended => NodeState::Suspended,
            _ => NodeState::Unknown,
        };
        let mut graph = building.graph.borrow_mut();
        if graph.node(id).map(|node| node.state) != Some(state) {
            graph.set_state(id, state);
            drop(graph);
            building.changed(core);
        }
    }
    if info
        .change_mask()
        .contains(pw::node::NodeChangeMask::PARAMS)
    {
        follow_format(building, core, id, info);
    }
    // **Only when the mask says so.** An info event fires for a state change
    // too, and then `props()` is empty rather than unchanged: rebuilding the
    // node from it would wipe the name of every device the moment anything was
    // written.
    if !info.change_mask().contains(pw::node::NodeChangeMask::PROPS) {
        return;
    }
    let Some(props) = info.props() else { return };
    let mut fresh = building.with_process(read_node(id, props));
    // This is the event the rest of the node comes in; from here on its
    // absences mean something.
    fresh.described = true;
    // Replacing the node wholesale would put every device back to Unknown,
    // without a format, whenever anything about it changed name.
    let mut graph = building.graph.borrow_mut();
    if let Some(known) = graph.node(id) {
        fresh.state = known.state;
        fresh.format.clone_from(&known.format);
    }
    if graph.node(id) == Some(&fresh) {
        return;
    }
    graph.upsert_node(fresh);
    drop(graph);
    building.changed(core);
}

/// A node's `Props`: its own level, and its monitor ports' when it has them.
fn read_node_props(building: &Building, core: &pw::core::CoreRc, id: GlobalId, param: &Pod) {
    let monitor = route::monitor_volume_from_pod(param)
        .is_some_and(|volume| building.graph.borrow_mut().set_monitor_volume(id, volume));
    if monitor {
        building.changed(core);
    }
    // A `Props` with no `channelVolumes` is not a level of zero; it is a node
    // that does not keep one. Storing it would draw a slider at the bottom under
    // a device that is playing.
    let Some(volume) = route::volume_from_pod(param).filter(|volume| !volume.channels.is_empty())
    else {
        return;
    };
    // Props come again for keys that are not the level, and each change
    // republishes the whole graph.
    if building.graph.borrow_mut().set_volume(id, volume) {
        building.changed(core);
    }
}

/// What a card is asked about: what it is doing, what it could be doing, which
/// socket it is on, and which sockets it has.
///
/// The first two give levels and profiles. The last two are
/// what makes a socket the card is not currently using visible at all: the
/// internal card here reports one sink and two jacks, and the
/// graphics card reports no node and three HDMI outputs.
const PARAMS: [ParamType; 4] = [
    ParamType::Route,
    ParamType::EnumRoute,
    ParamType::Profile,
    ParamType::EnumProfile,
];

/// A BlueZ card is also asked which codecs it offers and which one it uses;
/// other cards publish no codec, so they are not asked.
const BLUETOOTH_PARAMS: [ParamType; 6] = [
    ParamType::Route,
    ParamType::EnumRoute,
    ParamType::Profile,
    ParamType::EnumProfile,
    ParamType::PropInfo,
    ParamType::Props,
];

/// Follow a card's routes, which is to say the volume and mute of everything
/// with real hardware behind it.
pub(super) fn watch_device(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(device) = registry.bind::<pw::device::Device, _>(global) else {
        return;
    };
    let id = global.id;
    let params: &'static [ParamType] = if global
        .props
        .is_some_and(|props| props.get(*pw::keys::DEVICE_API) == Some("bluez5"))
    {
        &BLUETOOTH_PARAMS
    } else {
        &PARAMS
    };
    let listener = device
        .add_listener_local()
        // **A card does not push its routes.** Writing a volume to a route
        // changes it on the server (`wpctl` sees the new value immediately),
        // and the only thing that arrives here is an info event saying the
        // params moved. Without this the mixer would write 50%, the card would
        // go to 50%, and the slider would stay where it was until something
        // else disturbed the graph.
        .info({
            let building = building.clone();
            let core = core.clone();
            move |info| read_device_info(&building, &core, id, info, params)
        })
        .param({
            let building = building.clone();
            let core = core.clone();
            move |_seq, kind, _index, _next, param| {
                if let Some(param) = param
                    && read_device_param(&building, id, kind, param)
                {
                    building.changed(&core);
                }
            }
        })
        .register();
    device.subscribe_params(params);
    for kind in params {
        device.enum_params(0, Some(*kind), 0, u32::MAX);
    }
    building.watched.borrow_mut().insert(
        id,
        Watched::Device {
            _listener: listener,
            proxy: device,
        },
    );
}

/// A card's info event: what it says about itself, and that its params moved,
/// which is the moment to ask for them again.
fn read_device_info(
    building: &Building,
    core: &pw::core::CoreRc,
    id: GlobalId,
    info: &pw::device::DeviceInfoRef,
    params: &[ParamType],
) {
    // As with nodes, the registry global is the poor relation: the card's
    // description and form factor are in the info.
    if info
        .change_mask()
        .contains(pw::device::DeviceChangeMask::PROPS)
        && let Some(props) = info.props()
        && let Some(device) = read_device(id, props)
    {
        building.graph.borrow_mut().upsert_device(device);
        building.changed(core);
    }
    if !info
        .change_mask()
        .contains(pw::device::DeviceChangeMask::PARAMS)
    {
        return;
    }
    let watched = building.watched.borrow();
    if let Some(Watched::Device { proxy, .. }) = watched.get(&id) {
        // **All four, because a profile change moves all four.** Selecting HDMI
        // replaces the active route, the active profile, and which sockets are
        // reachable at all; asking only for `Route` left the mixer still
        // offering the analogue jack of a card that had stopped having one.
        for kind in params {
            proxy.enum_params(0, Some(*kind), 0, u32::MAX);
        }
    }
}

/// One param a card sent, straight into the graph. Whether it was one this
/// crate reads.
///
/// **One entry per event.** These lists arrive one item at a time with no start
/// and no end, exactly as the routes do. Gathering `EnumProfile` until the
/// enumeration looks finished would wait forever (it never looks finished) and
/// leave the profile list empty and a USB card's own headphone output hidden
/// behind a profile change nobody could see.
fn read_device_param(building: &Building, id: GlobalId, kind: ParamType, param: &Pod) -> bool {
    let mut graph = building.graph.borrow_mut();
    match kind {
        ParamType::Route => {
            if let Some(route) = route::route_from_pod(param) {
                graph.upsert_route(id, route);
            }
        }
        ParamType::EnumRoute => {
            if let Some(route) = route::route_from_pod(param) {
                graph.upsert_offered_route(id, route);
            }
        }
        ParamType::Profile => {
            if let Some(profile) = profile::profile_from_pod(param) {
                graph.set_active_profile(id, profile.index);
            }
        }
        ParamType::EnumProfile => {
            if let Some(profile) = profile::profile_from_pod(param) {
                graph.upsert_profile(id, profile);
            }
        }
        ParamType::PropInfo => {
            if let Some(codecs) = bluetooth_codec::bluetooth_codecs_from_pod(param) {
                graph.set_bluetooth_codecs(id, codecs);
            }
        }
        ParamType::Props => {
            if let Some(codec) = bluetooth_codec::bluetooth_codec_from_pod(param) {
                graph.set_bluetooth_codec(id, codec);
            }
        }
        _ => return false,
    }
    true
}

/// Follow which output and input everything uses by default.
///
/// The **current** keys, not the configured ones: `default.audio.sink` is what
/// the session manager settled on and therefore what is true right now, while
/// `default.configured.audio.sink` is what somebody asked for and may name a
/// device that is not plugged in. Reading the wish instead of the fact is how a
/// card would claim a headset that is in a drawer.
pub(super) fn watch_defaults(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |subject, key, _type, value| {
                match key {
                    Some("default.audio.sink") => {
                        let name = value.and_then(named_in_json);
                        building.graph.borrow_mut().set_default_sink(name);
                    }
                    Some("default.audio.source") => {
                        let name = value.and_then(named_in_json);
                        building.graph.borrow_mut().set_default_source(name);
                    }
                    // **Where a stream has been told to play**, which is not the
                    // property it opened with: this is the key everything that
                    // moves a stream writes (this crate, `wpctl`, the session
                    // manager's own restore), and the node's own
                    // `target.object` never changes when it is written. A card
                    // reading the property alone marked the device somebody had
                    // just moved the sound off, and the row would have come back
                    // saying so on the next reading.
                    //
                    // A bare string here, not the `{"name":…}` shape the default
                    // keys carry: measured as `value:'-1'` and as a plain node
                    // name. `target.node` is the deprecated spelling and is left
                    // alone.
                    Some("target.object") => {
                        building
                            .graph
                            .borrow_mut()
                            .set_target(subject, value.map(str::to_owned));
                    }
                    _ => return 0,
                }
                building.changed(&core);
                0
            }
        })
        .register();
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: "default".into(),
        },
    );
}

/// Follow WirePlumber's settings. `sm-settings` lists every one, defaults
/// included, and changes as they are written.
pub(super) fn watch_settings(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |_subject, key, _type, value| {
                // No key clears the whole object, which only WirePlumber
                // leaving does.
                let Some(key) = key else {
                    return 0;
                };
                building
                    .graph
                    .borrow_mut()
                    .set_setting(key, value.map(str::to_owned));
                building.changed(&core);
                0
            }
        })
        .register();
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: "sm-settings".into(),
        },
    );
}

/// The key where WirePlumber keeps the level of notification sounds, which
/// pavucontrol calls System Sounds.
const SYSTEM_SOUNDS: &str = "restore.stream.Output/Audio.media.role:Notification";

/// Follow the level the session manager gives notification sounds.
pub(super) fn watch_route_settings(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |_subject, key, _type, value| {
                // No key clears the whole object.
                if key.is_some_and(|key| key != SYSTEM_SOUNDS) {
                    return 0;
                }
                building
                    .graph
                    .borrow_mut()
                    .set_system_sounds(value.and_then(crate::Volume::from_stored));
                building.changed(&core);
                0
            }
        })
        .register();
    building
        .graph
        .borrow_mut()
        .set_route_settings(Some(global.id));
    building.changed(core);
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: "route-settings".into(),
        },
    );
}

/// Store the level of notification sounds; WirePlumber gives it to every new
/// one.
pub(super) fn write_system_sounds(building: &Building, level: Option<crate::Volume>) {
    let Some(level) = level else {
        log::info!("audio: the server keeps no level for notification sounds");
        return;
    };
    with_metadata(building, "route-settings", |metadata| {
        metadata.set_property(
            0,
            SYSTEM_SOUNDS,
            Some("Spa:String:JSON"),
            Some(&level.stored()),
        );
    });
}

/// Keep a metadata object to write to, without reading it.
pub(super) fn hold_metadata(
    building: &Building,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    name: &'static str,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let listener = metadata.add_listener_local().register();
    building.watched.borrow_mut().insert(
        global.id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: name.into(),
        },
    );
}

/// Read metadata object `name` as it is: its subject-0 entries in the
/// graph (see [`crate::Graph::metadata`]), a reading after each change. The
/// entries the server holds arrive right after the bind, before the
/// roundtrip [`Building::changed`] asks for.
pub(super) fn watch_named_metadata(
    building: &Rc<Building>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    name: &str,
) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let id = global.id;
    let listener = metadata
        .add_listener_local()
        .property({
            let building = building.clone();
            let core = core.clone();
            move |subject, key, _type, value| {
                if subject == 0
                    && building
                        .graph
                        .borrow_mut()
                        .set_metadata_entry(id, key, value)
                {
                    building.changed(&core);
                }
                0
            }
        })
        .register();
    building
        .graph
        .borrow_mut()
        .hold_metadata(id, name.to_owned());
    building.changed(core);
    building.watched.borrow_mut().insert(
        id,
        Watched::Metadata {
            _listener: listener,
            proxy: metadata,
            name: name.to_owned(),
        },
    );
}

/// The metadata carries `{"name":"alsa_output…"}` rather than a bare name.
///
/// **SPA JSON, not JSON.** The colon is optional there, and WirePlumber
/// restores a chosen device as `{ "name""alsa_output…" }`, which a JSON parser
/// refuses whole. So the key is found by hand and only the string after it is
/// read as JSON, escapes included.
fn named_in_json(value: &str) -> Option<String> {
    let (_, rest) = value.split_once("\"name\"")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    serde_json::Deserializer::from_str(rest)
        .into_iter::<String>()
        .next()?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::named_in_json;

    /// The default keys as WirePlumber writes them, in SPA JSON: the colon is
    /// optional, as in `pw-metadata`'s print of a choice WirePlumber restored
    /// at boot, and a name keeps JSON's escapes. One cut short is no name.
    #[test]
    fn default_name_from_metadata() {
        let cases = [
            (
                r#"{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}"#,
                Some("alsa_output.pci-0000_00_1f.3.analog-stereo"),
            ),
            (
                r#"{ "name""alsa_input.usb-Sonix.analog-stereo" }"#,
                Some("alsa_input.usb-Sonix.analog-stereo"),
            ),
            (r#"{ "name": "a\"b" }"#, Some("a\"b")),
            (r#"{"name":"back\\slash"}"#, Some("back\\slash")),
            (r#"{"name":"tab\there"}"#, Some("tab\there")),
            (r#"{ "name": "aé😀" }"#, Some("aé😀")),
            (r#"{"name":"cut"#, None),
            (r#"{"other":"x"}"#, None),
        ];
        for (value, name) in cases {
            assert_eq!(named_in_json(value).as_deref(), name, "{value}");
        }
    }
}
