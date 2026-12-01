// SPDX-License-Identifier: GPL-3.0-or-later
//! Carrying out an [`AudioCommand`]: finding, in the current reading, the
//! proxy or metadata a write has to land on, and writing it.

use std::rc::Rc;
use std::time::Instant;

use pipewire as pw;
use pw::spa::param::ParamType;

use super::watch::write_system_sounds;
use super::{AudioCommand, Building, Watched, with_metadata};
use crate::graph::{GlobalId, Graph, NodeKind, PortDirection};
use crate::route::{Iec958Codec, Volume};
use crate::tone::Reach;
use crate::{bluetooth_codec, profile, route};

/// Carry out one intention, or say in the log why it went nowhere.
///
/// Everything here is looked up in the current reading rather than remembered
/// from when the command was made: a card unplugged between the click and the
/// write leaves nothing to write to, and that is a log line, not a crash.
pub(super) fn apply(building: &Rc<Building>, command: &AudioCommand) {
    if let Some((level, change)) = level_change(command) {
        change_level(building, level, &change);
        return;
    }
    match command {
        AudioCommand::SetDefaultSink { node } => {
            // The person named another output since choosing a socket.
            building.choosing.set(None);
            write_default(building, *node, "sink");
        }
        AudioCommand::SetDefaultSource { node } => {
            write_default(building, *node, "source");
        }
        AudioCommand::PlayOn { stream, device } => {
            write_target(building, *stream, *device, &[NodeKind::Sink]);
        }
        AudioCommand::RecordFrom { stream, device } => {
            write_target(
                building,
                *stream,
                *device,
                &[NodeKind::Source, NodeKind::Sink],
            );
        }
        AudioCommand::WatchLevels { nodes } => watch_levels(building, nodes),
        #[cfg(feature = "spectrum")]
        AudioCommand::WatchSpectrum { node } => watch_spectrum(building, *node),
        AudioCommand::ChooseOutput {
            card,
            route,
            make_default,
        } => choose_route(building, *card, *route, *make_default),
        AudioCommand::ChooseProfile { card, profile } => {
            choose_profile(building, *card, *profile);
        }
        AudioCommand::SetLatencyOffset { card, route, nanos } => {
            set_latency_offset(building, *card, *route, *nanos);
        }
        AudioCommand::SetFormats {
            card,
            route,
            codecs,
        } => set_formats(building, *card, *route, codecs),
        AudioCommand::SetBluetoothCodec { card, codec } => {
            set_bluetooth_codec(building, *card, *codec);
        }
        AudioCommand::SetSetting { key, value } => set_setting(building, key, *value),
        AudioCommand::TestTone { device, position } => {
            test_tone(building, *device, Reach::Channel(*position));
        }
        AudioCommand::TestDevice { device } => test_tone(building, *device, Reach::Device),
        AudioCommand::HearingTone {
            device,
            position,
            pitch_hz,
            level_db,
        } => {
            let reach = Reach::Hearing {
                position: *position,
                pitch: *pitch_hz,
                level_db: *level_db,
            };
            test_tone(building, *device, reach);
        }
        AudioCommand::End { node } => end(building, *node),
        AudioCommand::SetMetadata { name, key, value } => {
            set_metadata(building, name, key, value.as_deref());
        }
        // Changed above, by `level_change`.
        AudioCommand::SetVolume { .. }
        | AudioCommand::SetMuted { .. }
        | AudioCommand::SetChannels { .. }
        | AudioCommand::SetMonitorVolume { .. }
        | AudioCommand::SetMonitorMuted { .. }
        | AudioCommand::SetMonitorChannels { .. }
        | AudioCommand::SetSystemSoundsVolume { .. }
        | AudioCommand::SetSystemSoundsMuted { .. }
        | AudioCommand::SetSystemSoundsChannels { .. } => {}
        // Taken by the loop before they reach here: they need the command
        // by value, or the loop itself.
        AudioCommand::Extension(_)
        | AudioCommand::Roundtrip
        | AudioCommand::Reconnect
        | AudioCommand::Shutdown
        | AudioCommand::Within { .. } => {}
    }
}

/// Write one subject-0 entry of metadata object `name`, or remove it.
fn set_metadata(building: &Building, name: &str, key: &str, value: Option<&str>) {
    if key.contains('\0') || value.is_some_and(|value| value.contains('\0')) {
        log::warn!("audio: a metadata entry holds no NUL byte; {key:?} not written");
        return;
    }
    with_metadata(building, name, |metadata| {
        metadata.set_property(0, key, None, value);
    });
}

/// A level a command can change.
enum Level {
    /// A node's own, or its card route's for a node that belongs to a card.
    Node(GlobalId),
    /// What a node's monitor ports pass on.
    Monitor(GlobalId),
    /// The notification sounds', kept by the session manager.
    SystemSounds,
}

/// What a command does to the level it names.
enum LevelChange<'a> {
    /// To this percentage, keeping the balance.
    Percent(f64),
    Muted(bool),
    /// These linear levels, one per channel.
    Channels(&'a [f32]),
}

impl LevelChange<'_> {
    fn applied_to(&self, volume: &Volume) -> Volume {
        match self {
            Self::Percent(percent) => volume.at_percent(*percent),
            Self::Muted(muted) => Volume {
                muted: *muted,
                ..volume.clone()
            },
            Self::Channels(channels) => volume.with_channels(channels),
        }
    }

    /// The part of the level this change writes.
    fn carried(&self) -> route::Carried {
        match self {
            Self::Percent(_) | Self::Channels(_) => route::Carried::Volumes,
            Self::Muted(_) => route::Carried::Mute,
        }
    }
}

/// The level `command` changes and how, or `None` for a command about
/// anything else.
fn level_change(command: &AudioCommand) -> Option<(Level, LevelChange<'_>)> {
    use LevelChange::{Channels, Muted, Percent};
    Some(match command {
        AudioCommand::SetVolume { node, percent } => (Level::Node(*node), Percent(*percent)),
        AudioCommand::SetMuted { node, muted } => (Level::Node(*node), Muted(*muted)),
        AudioCommand::SetChannels { node, channels } => (Level::Node(*node), Channels(channels)),
        AudioCommand::SetMonitorVolume { node, percent } => {
            (Level::Monitor(*node), Percent(*percent))
        }
        AudioCommand::SetMonitorMuted { node, muted } => (Level::Monitor(*node), Muted(*muted)),
        AudioCommand::SetMonitorChannels { node, channels } => {
            (Level::Monitor(*node), Channels(channels))
        }
        AudioCommand::SetSystemSoundsVolume { percent } => (Level::SystemSounds, Percent(*percent)),
        AudioCommand::SetSystemSoundsMuted { muted } => (Level::SystemSounds, Muted(*muted)),
        AudioCommand::SetSystemSoundsChannels { channels } => {
            (Level::SystemSounds, Channels(channels))
        }
        AudioCommand::SetDefaultSink { .. }
        | AudioCommand::SetDefaultSource { .. }
        | AudioCommand::PlayOn { .. }
        | AudioCommand::RecordFrom { .. }
        | AudioCommand::WatchLevels { .. }
        | AudioCommand::ChooseOutput { .. }
        | AudioCommand::ChooseProfile { .. }
        | AudioCommand::SetLatencyOffset { .. }
        | AudioCommand::SetFormats { .. }
        | AudioCommand::SetBluetoothCodec { .. }
        | AudioCommand::SetSetting { .. }
        | AudioCommand::TestTone { .. }
        | AudioCommand::TestDevice { .. }
        | AudioCommand::HearingTone { .. }
        | AudioCommand::End { .. }
        | AudioCommand::SetMetadata { .. }
        | AudioCommand::Roundtrip
        | AudioCommand::Extension(_)
        | AudioCommand::Reconnect
        | AudioCommand::Shutdown
        | AudioCommand::Within { .. } => return None,
        #[cfg(feature = "spectrum")]
        AudioCommand::WatchSpectrum { .. } => return None,
    })
}

/// Write `change` to `level`, or log that there is no such level to change.
fn change_level(building: &Rc<Building>, level: Level, change: &LevelChange) {
    match level {
        Level::Node(node) => {
            let changed = building
                .graph
                .borrow()
                .volume_of(node)
                .map(|volume| change.applied_to(volume));
            match (changed, change) {
                (Some(changed), _) => write_level(building, node, &changed, change.carried()),
                (None, LevelChange::Muted(_)) => log::info!("audio: node {node} cannot be muted"),
                (None, _) => log::info!("audio: node {node} has no level to set"),
            }
        }
        Level::Monitor(node) => {
            let changed = building
                .graph
                .borrow()
                .monitor_volume_of(node)
                .map(|volume| change.applied_to(volume));
            write_monitor(building, node, changed, change.carried());
        }
        Level::SystemSounds => {
            let kept = building.graph.borrow().system_sounds();
            write_system_sounds(building, kept.map(|volume| change.applied_to(&volume)));
        }
    }
}

/// Meter exactly `nodes`, on the live connection; with none, nothing.
fn watch_levels(building: &Building, nodes: &[(GlobalId, bool)]) {
    let core = building.core.borrow().clone();
    match core {
        Some(core) => building.meters.keep(
            &core,
            building.identity,
            &building.graph.borrow(),
            nodes,
            &building.events,
        ),
        None => building.meters.clear(),
    }
}

#[cfg(feature = "spectrum")]
fn watch_spectrum(building: &Building, node: Option<GlobalId>) {
    if let Some(core) = building.core.borrow().clone() {
        building.meters.analyze(
            &core,
            building.identity,
            &building.graph.borrow(),
            node,
            &building.events,
        );
    }
}

fn set_latency_offset(building: &Building, card: GlobalId, route: i32, nanos: i64) {
    let socket = building.graph.borrow().active_route(card, route).cloned();
    let watched = building.watched.borrow();
    match (socket, watched.get(&card)) {
        (Some(socket), Some(Watched::Device { proxy, .. })) => write_param(
            proxy,
            ParamType::Route,
            route::route_latency_pod(&socket, nanos),
        ),
        _ => log::info!("audio: card {card} is not using socket {route}"),
    }
}

fn set_formats(building: &Building, card: GlobalId, route: i32, codecs: &[Iec958Codec]) {
    let socket = building
        .graph
        .borrow()
        .active_route(card, route)
        .filter(|socket| socket.codecs.is_some())
        .cloned();
    let watched = building.watched.borrow();
    match (socket, watched.get(&card)) {
        (Some(socket), Some(Watched::Device { proxy, .. })) => write_param(
            proxy,
            ParamType::Route,
            route::route_codecs_pod(&socket, codecs),
        ),
        _ => log::info!("audio: card {card} has no passthrough socket {route}"),
    }
}

fn set_bluetooth_codec(building: &Building, card: GlobalId, codec: u32) {
    let offered = building
        .graph
        .borrow()
        .bluetooth_codecs(card)
        .iter()
        .any(|known| known.id == codec);
    let watched = building.watched.borrow();
    match (offered, watched.get(&card)) {
        (true, Some(Watched::Device { proxy, .. })) => write_param(
            proxy,
            ParamType::Props,
            bluetooth_codec::bluetooth_codec_pod(codec),
        ),
        _ => log::info!("audio: card {card} does not offer codec {codec}"),
    }
}

/// The persistent object is the one `wpctl settings --save` writes: WirePlumber
/// stores it and copies it into `sm-settings`, which is what its scripts and
/// this crate read.
fn set_setting(building: &Building, key: &str, value: bool) {
    with_metadata(building, "persistent-sm-settings", |metadata| {
        metadata.set_property(
            0,
            key,
            Some("Spa:String:JSON"),
            Some(if value { "true" } else { "false" }),
        );
    });
}

/// Take stream `node` off the server; any other node stays.
fn end(building: &Building, node: GlobalId) {
    let stream = building.graph.borrow().node(node).is_some_and(|node| {
        matches!(
            node.kind,
            NodeKind::PlaybackStream | NodeKind::CaptureStream
        )
    });
    if !stream {
        log::warn!("audio: {node} is no stream, left as it is");
        return;
    }
    if let Some(registry) = building.registry.borrow().as_ref() {
        let _ = registry.destroy_global(node);
    }
}

/// The serial of output `device` to play a tone on `reach` of. A channel the
/// output does not have is refused: with no port of that position to link
/// to, the tone would play nowhere.
fn tone_target(graph: &Graph, device: GlobalId, reach: Reach) -> Option<u64> {
    let has_channel = match reach {
        Reach::Channel(position) | Reach::Hearing { position, .. } => {
            graph.volume_of(device).is_none_or(|volume| {
                volume.positions.is_empty() || volume.positions.contains(&position)
            })
        }
        Reach::Device => true,
    };
    graph
        .node(device)
        .filter(|node| node.kind == NodeKind::Sink && has_channel)
        .and_then(|node| node.serial)
}

/// Start a tone on `reach` of one output, in place of any still playing
/// (see [`tone_target`]).
fn test_tone(building: &Building, device: GlobalId, reach: Reach) {
    let target = tone_target(&building.graph.borrow(), device, reach);
    let core = building.core.borrow().clone();
    let (Some(target), Some(core)) = (target, core) else {
        log::info!("audio: no {reach:?} on output {device} to test");
        return;
    };
    building.tone.replace(None);
    let tone = building.tones.get() + 1;
    building.tones.set(tone);
    match crate::tone::Tone::play(
        &core,
        building.identity,
        &target.to_string(),
        reach,
        tone,
        building.tone_done.clone(),
    ) {
        Ok(playing) => {
            building.tone.replace(Some((tone, playing)));
        }
        Err(error) => log::info!("audio: no test tone on {device}: {error}"),
    }
}

/// Put a level on a node's monitor ports, which every node keeps in its own
/// `Props`, a card's included.
fn write_monitor(
    building: &Building,
    node: GlobalId,
    level: Option<Volume>,
    carried: route::Carried,
) {
    let Some(level) = level else {
        log::info!("audio: node {node} has no monitor level to set");
        return;
    };
    let watched = building.watched.borrow();
    let Some(Watched::Node { proxy, .. }) = watched.get(&node) else {
        log::info!("audio: node {node} is not one we follow");
        return;
    };
    match route::monitor_props_pod(&level, carried) {
        Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
            Some(pod) => proxy.set_param(ParamType::Props, 0, pod),
            None => log::warn!("audio: the monitor level we built is not a pod"),
        },
        Err(error) => log::warn!("audio: {error}"),
    }
}

/// Put a level where this node actually keeps it.
///
/// The route when the node belongs to a card, its own properties otherwise.
/// Writing `Props` to an ALSA sink is accepted by the server and applies a
/// software gain on top of a mixer control nobody moved, which is a slider that
/// works once and then disagrees with everything else on the machine.
fn write_level(building: &Rc<Building>, node: GlobalId, level: &Volume, carried: route::Carried) {
    let route = building.graph.borrow().route_of(node).cloned();
    let watched = building.watched.borrow();
    if let Some(route) = route {
        let device = building
            .graph
            .borrow()
            .node(node)
            .and_then(|node| node.device_id);
        let Some(Watched::Device { proxy: device, .. }) = device.and_then(|id| watched.get(&id))
        else {
            log::info!("audio: node {node} has a route but its card is gone");
            return;
        };
        match route::route_pod(&route, level, carried) {
            Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
                Some(pod) => device.set_param(ParamType::Route, 0, pod),
                None => log::warn!("audio: the route we built is not a pod"),
            },
            Err(error) => log::warn!("audio: {error}"),
        }
        return;
    }
    let Some(Watched::Node { proxy, .. }) = watched.get(&node) else {
        log::info!("audio: node {node} is not one we follow");
        return;
    };
    match route::props_pod(level, carried) {
        Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
            Some(pod) => proxy.set_param(ParamType::Props, 0, pod),
            None => log::warn!("audio: the level we built is not a pod"),
        },
        Err(error) => log::warn!("audio: {error}"),
    }
}

/// Write one card's profile, and nothing else.
///
/// No route write follows, which is the difference from [`choose_route`]: the card
/// rebuilds its nodes and picks its own default route for the profile, and a route
/// index from the old profile would name a socket the new one may not have.
fn choose_profile(building: &Rc<Building>, card: GlobalId, profile: i32) {
    let offered = building
        .graph
        .borrow()
        .profiles_of(card)
        .any(|known| known.index == profile);
    if !offered {
        log::info!("audio: card {card} does not offer profile {profile}");
        return;
    }
    let watched = building.watched.borrow();
    let Some(Watched::Device { proxy, .. }) = watched.get(&card) else {
        log::info!("audio: card {card} is not one we follow");
        return;
    };
    write_param(proxy, ParamType::Profile, profile::profile_pod(profile));
}

/// Send the sound out of one socket, changing the card's job first if that is
/// what reaching it takes.
///
/// **The profile before the route, and both in the same command.** A profile
/// selected on its own leaves the card on whichever socket it prefers, which is
/// how pressing "HDMI 3" would land the sound on HDMI 2; and a route written for
/// a profile that is not selected is refused by the card with no error anybody
/// sees. The route write is sent immediately after: the card rebuilds its nodes
/// asynchronously, but a `Route` param does not wait for them.
///
/// With `make_default`, the socket's sink is named the default output once
/// it is there: see [`Building::name_chosen_socket`]. Without it, a choice
/// still waiting for its sink is dropped: the person has chosen again.
fn choose_route(building: &Rc<Building>, card: GlobalId, route: i32, make_default: bool) {
    let (wanted, socket, selected) = {
        let graph = building.graph.borrow();
        let wanted = graph
            .outputs()
            .into_iter()
            .find(|output| output.card == card && output.route == route);
        let socket = graph.offered_route(card, route).cloned();
        let selected = graph.active_profile(card);
        (wanted, socket, selected)
    };
    let Some(socket) = socket else {
        log::info!("audio: card {card} no longer offers socket {route}");
        return;
    };
    let watched = building.watched.borrow();
    let Some(Watched::Device { proxy, .. }) = watched.get(&card) else {
        log::info!("audio: card {card} is not one we follow");
        return;
    };
    // An input socket has no sink to name.
    let naming = make_default && wanted.is_some();
    // Inputs are not in `outputs()`, and a socket of the selected profile needs
    // no switch either way.
    let profile = match wanted.and_then(|wanted| wanted.needs) {
        Some(switch) => {
            write_param(
                proxy,
                ParamType::Profile,
                profile::profile_pod(switch.index),
            );
            switch.index
        }
        // Already in the selected profile, so the route is the whole change,
        // unless the card never made the node that carries it.
        None => {
            let profile = selected.unwrap_or_default();
            reopen_without_node(building, card, &socket, profile);
            profile
        }
    };
    let device = building
        .graph
        .borrow()
        .socket_device(card, &socket, profile);
    write_param(
        proxy,
        ParamType::Route,
        route::route_choice_pod(&socket, device),
    );
    drop(watched);
    building
        .choosing
        .set(naming.then(|| (card, route, Instant::now())));
    building.name_chosen_socket();
}

/// Reopen `card` when it never made the node that carries `socket`: see
/// [`Graph::card_to_reopen`].
fn reopen_without_node(building: &Building, card: GlobalId, socket: &crate::Route, profile: i32) {
    let kind = match socket.direction {
        PortDirection::Output => NodeKind::Sink,
        PortDirection::Input => NodeKind::Source,
    };
    let reopen = {
        let graph = building.graph.borrow();
        let device = graph.socket_device(card, socket, profile);
        graph.card_to_reopen(card, device, kind)
    };
    if let Some(profiles) = reopen {
        reopen_card(building, card, profiles);
    }
}

/// Select a card's `off` profile and then its selected one, so it publishes its
/// nodes again: see [`Graph::card_to_reopen`].
fn reopen_card(building: &Building, card: GlobalId, (off, selected): (i32, i32)) {
    if let Some(Watched::Device { proxy, .. }) = building.watched.borrow().get(&card) {
        log::info!("audio: reopening card {card}");
        write_param(proxy, ParamType::Profile, profile::profile_pod(off));
        write_param(proxy, ParamType::Profile, profile::profile_pod(selected));
    }
}

/// Send one built param to a card, saying which one failed if it did.
fn write_param(device: &pw::device::Device, kind: ParamType, built: Result<Vec<u8>, String>) {
    match built {
        Ok(bytes) => match pw::spa::pod::Pod::from_bytes(&bytes) {
            Some(pod) => device.set_param(kind, 0, pod),
            None => log::warn!("audio: what we built for {kind:?} is not a pod"),
        },
        Err(error) => log::warn!("audio: {error}"),
    }
}

/// Name the default output or input.
///
/// **The configured key, not the current one.** `default.audio.sink` is
/// WirePlumber's own answer, recomputed whenever devices come and go; writing
/// there is arguing with the session manager and it wins at the next hotplug.
/// `default.configured.audio.sink` is where a person's choice belongs, and it is
/// what `wpctl set-default` writes.
///
/// A node its card has to publish again is reopened first; the configured name
/// then applies to the node that replaces it.
/// Name `node` the default of `kind`; whether the write went to the server.
pub(super) fn write_default(building: &Building, node: GlobalId, kind: &str) -> bool {
    let (name, card) = {
        let graph = building.graph.borrow();
        let found = graph.node(node);
        let card = found.and_then(|found| {
            let card = found.device_id?;
            let profiles = graph.card_to_reopen(card, found.card_profile_device?, found.kind)?;
            Some((card, profiles))
        });
        (found.map(|found| found.name.clone()), card)
    };
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        log::info!("audio: node {node} has no name to make default");
        return false;
    };
    if let Some((card, profiles)) = card {
        reopen_card(building, card, profiles);
    }
    with_metadata(building, "default", |metadata| {
        metadata.set_property(
            0,
            &format!("default.configured.audio.{kind}"),
            Some("Spa:String:JSON"),
            Some(&serde_json::json!({ "name": name }).to_string()),
        );
    })
}

/// Point one stream at a device of one of `kinds`, or hand it back to the
/// default.
///
/// **"Follow the default" is `-1`, not an empty key.** Removing `target.object`
/// leaves the last saved target in WirePlumber's own state, so the stream goes
/// back where it was told to go last week; `-1` is the value the session manager
/// reads as "no target" and the value that clears what it remembered.
///
/// **The serial, not the name**, as `pipewire-pulse` writes it. WirePlumber
/// matches a name only against devices facing the stream, so a recording
/// pointed at a sink by name falls back to the default input, and it saves a
/// target only when it can resolve it as a serial: a name was saved as no target
/// and the choice was forgotten when the program played again.
pub(super) fn write_target(
    building: &Building,
    stream: GlobalId,
    device: Option<GlobalId>,
    kinds: &[NodeKind],
) {
    let target = match device {
        None => String::from("-1"),
        Some(device) => {
            let serial = building
                .graph
                .borrow()
                .node(device)
                .filter(|node| kinds.contains(&node.kind))
                .and_then(|node| node.serial);
            match serial {
                Some(serial) => serial.to_string(),
                None => {
                    log::info!("audio: there is no device {device} to send stream {stream} to");
                    return;
                }
            }
        }
    };
    with_metadata(building, "default", |metadata| {
        metadata.set_property(stream, "target.object", Some("Spa:Id"), Some(&target));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone plays on a channel the output has, or on any channel of one
    /// whose positions are unknown, and never on a node that is no output.
    #[test]
    fn tone_only_on_a_channel_the_output_has() {
        const FL: u32 = pw::spa::sys::SPA_AUDIO_CHANNEL_FL;
        const LFE: u32 = pw::spa::sys::SPA_AUDIO_CHANNEL_LFE;
        let mut graph = Graph::default();
        for (id, kind) in [
            (1, NodeKind::Sink),
            (2, NodeKind::Sink),
            (3, NodeKind::Source),
        ] {
            graph.upsert_node(crate::Node {
                id,
                serial: Some(u64::from(id) + 1000),
                kind,
                ..crate::Node::default()
            });
        }
        graph.set_volume(
            1,
            Volume {
                channels: vec![1.0, 1.0],
                positions: vec![FL, pw::spa::sys::SPA_AUDIO_CHANNEL_FR],
                ..Volume::default()
            },
        );
        let hearing = |position| Reach::Hearing {
            position,
            pitch: 1000.0,
            level_db: -40.0,
        };
        for (device, reach, target) in [
            (1, Reach::Channel(FL), Some(1001)),
            (1, Reach::Channel(LFE), None),
            (1, hearing(LFE), None),
            (1, Reach::Device, Some(1001)),
            (2, Reach::Channel(LFE), Some(1002)),
            (3, Reach::Device, None),
            (4, Reach::Device, None),
        ] {
            assert_eq!(
                tone_target(&graph, device, reach),
                target,
                "{device} {reach:?}"
            );
        }
    }
}
