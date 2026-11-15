//! What a program playing or recording is called: the name it gives
//! itself, or its media player's, the line under it, its icons, and the
//! numbers that tell alike streams apart.
use crate::mpris::Player;
use crate::tr;
use bigsound_audio::Node;
use std::collections::HashMap;

/// Chromium's name for every tab's stream, which says nothing.
const GENERIC_MEDIA: &str = "Playback";

/// Names a stream gives that say which engine plays it, not which program:
/// every Electron and CEF program plays as Chromium.
const ENGINE_NAMES: [&str; 1] = ["Chromium"];

/// Whether the media player `player` names the program better than its
/// stream `node` does: the stream gives no name of its own, or its binary's
/// as it is on disk ("spotify", not "Firefox"), or an engine's, and the
/// player gives one.
pub(super) fn player_names(node: &Node, player: Option<&Player>) -> bool {
    if player.is_none_or(|player| player.identity.is_empty()) {
        return false;
    }
    let Some(name) = node
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return true;
    };
    ENGINE_NAMES.contains(&name)
        || node
            .app_binary
            .as_deref()
            .is_some_and(|binary| binary == name)
}

/// What a program is called: the name it gives itself, else its media
/// player's when the stream's says nothing of the program, else the node's.
pub(super) fn program_name(node: &Node, player: Option<&Player>) -> String {
    if let Some(player) = player.filter(|_| player_names(node, player)) {
        return player.identity.clone();
    }
    [node.app_name.as_deref(), Some(node.label.as_str())]
        .into_iter()
        .flatten()
        .find(|name| !name.trim().is_empty())
        .map_or_else(|| tr("Unknown program"), str::to_owned)
}

/// The icons a program may have, best first: its media player's when the
/// player names it, then those its stream gives.
pub(super) fn program_icons<'a>(node: &'a Node, player: Option<&'a Player>) -> Vec<&'a str> {
    let player_icon = player
        .filter(|player| player_names(node, Some(player)))
        .map(|player| player.icon.as_str());
    [
        player_icon,
        node.app_icon.as_deref(),
        node.app_id.as_deref(),
        node.app_binary.as_deref(),
        Some("application-x-executable"),
    ]
    .into_iter()
    .flatten()
    .filter(|name| !name.is_empty())
    .collect()
}

/// A stream's name and media line: the matching media player's track
/// (title, artist and album, the parts it gives), else the stream's own
/// title when it says something.
pub(super) fn titles(node: &Node, player: Option<&Player>) -> (String, String) {
    let name = program_name(node, player);
    let detail = match player {
        Some(player) if !player.title.is_empty() => {
            let mut text = player.title.clone();
            if !player.artist.is_empty() {
                text = format!("{text} — {}", player.artist);
            }
            if !player.album.is_empty() {
                text = format!("{text} · {}", player.album);
            }
            if !player.playing {
                text = tr("{media} · Paused").replace("{media}", &text);
            }
            text
        }
        _ => node
            .media_name
            .as_deref()
            .map(str::trim)
            .filter(|media| !media.is_empty() && *media != GENERIC_MEDIA && *media != name)
            .unwrap_or_default()
            .to_owned(),
    };
    (name, detail)
}

/// Streams that would read the same are told apart by a number counted per
/// program, in list order.
pub(super) fn numbered(titles: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut numbers: HashMap<String, u32> = HashMap::new();
    titles
        .iter()
        .map(|(name, detail)| {
            if titles
                .iter()
                .filter(|other| other.0 == *name && other.1 == *detail)
                .count()
                < 2
            {
                return (name.clone(), detail.clone());
            }
            let number = numbers.entry(name.clone()).or_insert(0);
            *number += 1;
            (
                tr("{program} – audio {number}")
                    .replace("{program}", name)
                    .replace("{number}", &number.to_string()),
                String::new(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(app: &str, media: &str) -> Node {
        Node {
            app_name: Some(app.to_owned()),
            media_name: Some(media.to_owned()),
            ..Node::default()
        }
    }

    #[test]
    fn alike_streams_are_numbered() {
        let streams = [
            stream("Chromium", "Playback"),
            stream("Firefox", "Lecture - YouTube"),
            stream("Chromium", "Playback"),
            stream("Firefox", "Song"),
            stream("Firefox", "Song"),
            stream("", ""),
            stream("Jogo", ""),
        ];
        let titles = numbered(streams.iter().map(|node| titles(node, None)).collect());
        let titles: Vec<(&str, &str)> = titles
            .iter()
            .map(|(name, detail)| (name.as_str(), detail.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                ("Chromium – audio 1", ""),
                ("Firefox", "Lecture - YouTube"),
                ("Chromium – audio 2", ""),
                ("Firefox – audio 1", ""),
                ("Firefox – audio 2", ""),
                ("Unknown program", ""),
                ("Jogo", ""),
            ]
        );
    }

    #[test]
    fn player_names_generic_streams() {
        let player = |identity: &str| Player {
            identity: identity.to_owned(),
            ..Player::default()
        };
        let node = |app: Option<&str>, binary: &str| Node {
            app_name: app.map(str::to_owned),
            app_binary: Some(binary.to_owned()),
            label: "alsa_playback.player".to_owned(),
            ..Node::default()
        };
        for (stream, identity, shown) in [
            (node(Some("radio"), "radio"), "Rádio", "Rádio"),
            (node(Some("Chromium"), "spotify"), "Spotify", "Spotify"),
            (node(None, "mpv"), "mpv Media Player", "mpv Media Player"),
            (
                node(Some("  "), "mpv"),
                "mpv Media Player",
                "mpv Media Player",
            ),
            (
                node(Some("Firefox"), "firefox"),
                "Mozilla Firefox",
                "Firefox",
            ),
            (
                node(Some("Rhythmbox"), "rhythmbox"),
                "Rhythmbox",
                "Rhythmbox",
            ),
            (node(Some("radio"), "radio"), "", "radio"),
        ] {
            assert_eq!(program_name(&stream, Some(&player(identity))), shown);
        }
        assert_eq!(program_name(&node(Some("radio"), "radio"), None), "radio");
    }
}
