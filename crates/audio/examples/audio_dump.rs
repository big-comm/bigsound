// SPDX-License-Identifier: GPL-3.0-or-later
//! Print the graph as this crate reads it, and keep printing as it changes.
//!
//! The screen before the screens: every classification the mixer pages make is
//! visible here first, in the session it is made in.
//!
//! ```text
//! scripts/audio-session.sh --fixtures cargo run -p bigsound-audio --example audio_dump
//! ```

// allow-noisy-log: the example prints the graph it reads.

use bigsound_audio::{AudioConnection, AudioEvent, Graph, Identity, Node, NodeKind};

/// BigSound's own words, as the mixer names itself: this prints the graph as
/// the mixer pages classify it, its own meters included.
const BIGSOUND: Identity = Identity {
    app_id: "com.bigcommunity.BigSound",
    app_name: "BigSound",
    meter_name: "bigsound.meter",
};

fn main() {
    let audio = AudioConnection::spawn(BIGSOUND);
    println!("reading the graph — Ctrl+C to stop");
    // `--meter <name>[,<name>]` watches those nodes' levels, which is how the tap
    // is checked against a signal somebody can hear.
    //
    // **By name, not by id.** Ids are handed out afresh on every connection, so a
    // number copied from an earlier run names a different object or none at all,
    // and `keep` skips a node it cannot find without saying so, which read as "the
    // meter is broken" for an afternoon.
    if let Some(list) = std::env::args().skip_while(|arg| arg != "--meter").nth(1) {
        let graph = bigsound_audio::read_once(BIGSOUND, std::time::Duration::from_secs(3))
            .expect("a graph to look the names up in");
        let mut nodes: Vec<(u32, bool)> = Vec::new();
        for name in list.split(',').map(str::trim) {
            match graph.nodes().find(|node| node.name == name) {
                Some(node) => {
                    println!("medindo {name} ({})", node.id);
                    nodes.push((node.id, node.kind == bigsound_audio::NodeKind::Sink));
                }
                None => println!("não há nó chamado {name}"),
            }
        }
        audio.send(bigsound_audio::AudioCommand::WatchLevels { nodes });
    }
    for event in audio.events.iter() {
        match event {
            AudioEvent::Graph(graph) => dump(&graph),
            AudioEvent::Unavailable { reason } => println!("\n-- no graph: {reason}"),
            AudioEvent::Level { node, peak } => println!("   nível {node}: {peak:.3}"),
            other => println!("   {other:?}"),
        }
    }
}

fn dump(graph: &Graph) {
    let mut nodes: Vec<_> = graph.nodes().collect();
    nodes.sort_by_key(|node| node.id);
    let named =
        |node: Option<&Node>| node.map_or_else(|| String::from("—"), |node| node.label.clone());
    println!(
        "\n-- {} nós · padrão: saída {} · entrada {}",
        nodes.len(),
        named(graph.default_sink()),
        named(graph.default_source()),
    );
    dump_profiles(graph);
    dump_outputs(graph);
    dump_recordings(graph);
    for node in nodes {
        let kind = match node.kind {
            NodeKind::Sink => "saída  ",
            NodeKind::Source => "entrada",
            NodeKind::PlaybackStream => "toca   ",
            NodeKind::CaptureStream => "grava  ",
            NodeKind::Other => "       ",
        };
        let notes = notes_on(graph, node);
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!("  [{}]", notes.join(" · "))
        };
        println!("{:>5} {kind} {}{notes}", node.id, node.label);
    }
}

/// **Every job each card can be doing, with what it gives and what it costs.**
/// The counts are what a job costs ("sem microfone" is `0 in`), and they come
/// from the profile's `classes`, which is the one part of a profile that cannot
/// be read off `wpctl status`. A card in `off` prints `0 out · 0 in`, which is
/// exactly why an HDMI output can be missing from the list of outputs.
fn dump_profiles(graph: &Graph) {
    for card in graph.cards() {
        let active = graph.active_profile(card.id);
        let mut profiles: Vec<&bigsound_audio::Profile> = graph.profiles_of(card.id).collect();
        profiles.sort_by_key(|profile| profile.index);
        for profile in profiles {
            let now = if Some(profile.index) == active {
                "●"
            } else {
                " "
            };
            println!(
                "   {now} MODO {:<40} {} out · {} in · {:?}",
                profile.description, profile.sinks, profile.sources, profile.available
            );
        }
    }
}

/// Where the sound CAN come out of, which is not the list of sinks: a socket the
/// card is not using has no node.
fn dump_outputs(graph: &Graph) {
    for output in graph.outputs() {
        let card = graph
            .card(output.card)
            .map_or("—", |card| card.description.as_str());
        let state = match (&output.node, &output.needs) {
            (Some(node), _) => format!("em uso pelo nó {node}"),
            (None, None) => String::from("disponível"),
            (None, Some(switch)) if switch.loses.is_empty() => {
                format!("exige o perfil \"{}\"", switch.description)
            }
            (None, Some(switch)) => format!(
                "exige o perfil \"{}\" e perde {}",
                switch.description,
                switch.loses.join(", ")
            ),
        };
        println!(
            "   SAÍDA {:<24} {card} · rota {} · {state}",
            output.description, output.route
        );
    }
}

fn dump_recordings(graph: &Graph) {
    for found in graph.recordings(&BIGSOUND) {
        println!(
            "   GRAVANDO {:<18} de {:<10} [{}]",
            found.who,
            match &found.origin {
                bigsound_audio::Origin::Microphone(name) => format!("microfone {name}"),
                bigsound_audio::Origin::Monitor(name) => format!("saída {name}"),
                bigsound_audio::Origin::Program(name) => format!("programa {name}"),
                bigsound_audio::Origin::Virtual(name) => format!("virtual {name}"),
                bigsound_audio::Origin::Nothing => String::from("nada"),
                other => format!("{other:?}"),
            },
            found.chain.join(" → ")
        );
    }
}

/// Everything the graph says about one node, each as a few words.
fn notes_on(graph: &Graph, node: &Node) -> Vec<String> {
    let mut notes = vec![
        match node.state {
            bigsound_audio::NodeState::Running => "tocando",
            bigsound_audio::NodeState::Idle => "parado",
            bigsound_audio::NodeState::Suspended => "suspenso",
            bigsound_audio::NodeState::Unknown => "?",
        }
        .to_owned(),
    ];
    if node.kind.is_device() && graph.is_in_use(node.id) {
        notes.push("em uso".to_owned());
    }
    if graph.reads_a_monitor(node.id) {
        notes.push("lê um monitor".to_owned());
    }
    if let Some(volume) = graph.volume_of(node.id) {
        notes.push(format!(
            "{:.0}%{}",
            volume.percent(),
            if volume.muted { " mudo" } else { "" }
        ));
    }
    if let Some(route) = graph.route_of(node.id) {
        notes.push(format!("rota {} ({})", route.description, route.name));
    }
    if let Some(device) = graph.device_of(node.id) {
        notes.push(format!(
            "placa {} [{}]",
            device.description,
            device.form_factor.as_deref().unwrap_or("sem forma")
        ));
    }
    if let Some(target) = &node.target {
        notes.push(format!("alvo {target}"));
    }
    if node.is_ours(&BIGSOUND) {
        notes.push("nosso".to_owned());
    }
    let upstream: Vec<&str> = graph
        .upstream(node.id)
        .iter()
        .filter_map(|id| graph.node(*id))
        .map(|node| node.label.as_str())
        .collect();
    if !upstream.is_empty() {
        notes.push(format!("vem de {}", upstream.join(" ← ")));
    }
    notes
}
