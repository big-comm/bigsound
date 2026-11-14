// SPDX-License-Identifier: GPL-3.0-or-later
//! Following what nodes, cards and metadata say about themselves: each bound
//! proxy's events land in the graph being built.

// allow-noisy-log: diagnostics go through `log`; the program using the crate picks the level.

use std::rc::Rc;

use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::utils::dict::DictRef;

use super::{Building, Watched, read_device, read_node, with_metadata};
use crate::graph::NodeState;
use crate::{bluetooth_codec, profile, route};

/// Follow a node's own level. Streams and virtual nodes keep it here; a node
/// that belongs to a card keeps the one that matters on its route instead, and
/// [`Graph::volume_of`](crate::Graph::volume_of) knows which to believe.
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
            move |info| {
                // What it is doing arrives in its own event, and separately from
                // the properties: the two masks are read one after the other and
                // neither may blank the other.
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
                        building.changed(&core);
                    }
                }
                // **Only when the mask says so.** An info event fires for a
                // state change too, and then `props()` is empty rather than
                // unchanged: rebuilding the node from it would wipe the name of
                // every device the moment anything was written.
                if !info.change_mask().contains(pw::node::NodeChangeMask::PROPS) {
                    return;
                }
                let Some(props) = info.props() else { return };
                let mut fresh = building.with_process(read_node(id, props));
                // This is the event the rest of the node comes in; from here on
                // its absences mean something.
                fresh.described = true;
                // Replacing the node wholesale would put every device back to
                // Unknown whenever anything about it changed name.
                fresh.state = building
                    .graph
                    .borrow()
                    .node(id)
                    .map_or(NodeState::Unknown, |node| node.state);
                let mut graph = building.graph.borrow_mut();
                if graph.node(id) == Some(&fresh) {
                    return;
                }
                graph.upsert_node(fresh);
                drop(graph);
                building.changed(&core);
            }
        })
        .param({
            let building = building.clone();
            let core = core.clone();
            move |_seq, kind, _index, _next, param| {
                let Some(param) = param.filter(|_| kind == ParamType::Props) else {
                    return;
                };
                let monitor = route::monitor_volume_from_pod(param).is_some_and(|volume| {
                    building.graph.borrow_mut().set_monitor_volume(id, volume)
                });
                if monitor {
                    building.changed(&core);
                }
                // A `Props` with no `channelVolumes` is not a level of zero; it
                // is a node that does not keep one. Storing it would draw a
                // slider at the bottom under a device that is playing.
                let Some(volume) =
                    route::volume_from_pod(param).filter(|volume| !volume.channels.is_empty())
                else {
                    return;
                };
                // Props come again for keys that are not the level, and each
                // change republishes the whole graph.
                if building.graph.borrow_mut().set_volume(id, volume) {
                    building.changed(&core);
                }
            }
        })
        .register();
    // Both, and neither is redundant: `subscribe_params` reports later changes,
    // `enum_params` is what delivers the value the object already has. With only
    // the subscription a device never sent its routes at all.
    node.subscribe_params(&[ParamType::Props]);
    node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);
    building.watched.borrow_mut().insert(
        id,
        Watched::Node {
            _listener: listener,
            proxy: node,
        },
    );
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
            move |info| {
                // As with nodes, the registry global is the poor relation: the
                // card's description and form factor are in the info.
                if info
                    .change_mask()
                    .contains(pw::device::DeviceChangeMask::PROPS)
                    && let Some(props) = info.props()
                    && let Some(device) = read_device(id, props)
                {
                    building.graph.borrow_mut().upsert_device(device);
                    building.changed(&core);
                }
                if !info
                    .change_mask()
                    .contains(pw::device::DeviceChangeMask::PARAMS)
                {
                    return;
                }
                let watched = building.watched.borrow();
                if let Some(Watched::Device { proxy, .. }) = watched.get(&id) {
                    // **All four, because a profile change moves all four.**
                    // Selecting HDMI replaces the active route, the active
                    // profile, and which sockets are reachable at all; asking
                    // only for `Route` left the mixer still offering the
                    // analogue jack of a card that had stopped having one.
                    for kind in params {
                        proxy.enum_params(0, Some(*kind), 0, u32::MAX);
                    }
                }
            }
        })
        .param({
            let building = building.clone();
            let core = core.clone();
            // **One entry per event, straight into the graph.** These lists
            // arrive one item at a time with no start and no end, exactly as the
            // routes do. Gathering `EnumProfile` until the enumeration looks
            // finished would wait forever (it never looks finished) and leave
            // the profile list empty and a USB card's own headphone output hidden
            // behind a profile change nobody could see.
            move |_seq, kind, _index, _next, param| {
                let Some(param) = param else { return };
                match kind {
                    ParamType::Route => {
                        if let Some(route) = route::route_from_pod(param) {
                            building.graph.borrow_mut().upsert_route(id, route);
                        }
                    }
                    ParamType::EnumRoute => {
                        if let Some(route) = route::route_from_pod(param) {
                            building.graph.borrow_mut().upsert_offered_route(id, route);
                        }
                    }
                    ParamType::Profile => {
                        if let Some(profile) = profile::profile_from_pod(param) {
                            building
                                .graph
                                .borrow_mut()
                                .set_active_profile(id, profile.index);
                        }
                    }
                    ParamType::EnumProfile => {
                        if let Some(profile) = profile::profile_from_pod(param) {
                            building.graph.borrow_mut().upsert_profile(id, profile);
                        }
                    }
                    ParamType::PropInfo => {
                        if let Some(codecs) = bluetooth_codec::bluetooth_codecs_from_pod(param) {
                            building.graph.borrow_mut().set_bluetooth_codecs(id, codecs);
                        }
                    }
                    ParamType::Props => {
                        if let Some(codec) = bluetooth_codec::bluetooth_codec_from_pod(param) {
                            building.graph.borrow_mut().set_bluetooth_codec(id, codec);
                        }
                    }
                    _ => return,
                }
                building.changed(&core);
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
            name: "default",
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
            name: "sm-settings",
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
            name: "route-settings",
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
            name,
        },
    );
}

/// The metadata carries `{"name":"alsa_output…"}` rather than a bare name.
fn named_in_json(value: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(value).ok()?;
    Some(value.get("name")?.as_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::named_in_json;

    /// The `default.audio.sink` metadata value as WirePlumber writes it, and one
    /// cut short.
    #[test]
    fn default_name_from_metadata() {
        assert_eq!(
            named_in_json(r#"{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}"#).as_deref(),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
        );
        assert_eq!(named_in_json(r#"{"name":"cut"#), None);
    }
}
