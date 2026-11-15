//! One program in Programas: a playing or recording stream as a mixer strip.
//! Its lead is the program's icon, or the cover of what its media player
//! plays when the player names a local file for it. Its tools are previous,
//! play/pause and next when a media player matches it, where it plays
//! (or records from), Voz on a playing one and Canais; with Voz on, the mark
//! under it remembers Voz for the program, and it stays while the program
//! is remembered.
use super::cover::Covers;
use super::{send_audio, voice_usable, Choice, Programs, Section, FILTER_SINK};
use crate::audio::Audio;
use crate::client::send;
use crate::daemon::{Command, State, VoiceStream};
use crate::mixer::{self, Strip, Write};
use crate::mpris::{Control, Player};
use crate::naming::{icon, naming, show_icon, Naming};
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, NodeKind};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// Programs that play a stream per tab, whose mark names every tab.
const BROWSERS: [&str; 12] = [
    "firefox",
    "librewolf",
    "chromium",
    "chrome",
    "google-chrome",
    "brave",
    "vivaldi",
    "opera",
    "msedge",
    "epiphany",
    "falkon",
    "zen",
];

/// The side of a program's icon or cover, in logical pixels.
const LEAD_SIZE: i32 = 40;

/// The track whose cover a strip shows or waits for: its player, the
/// cover's URI, its title and album.
#[derive(Clone, Debug, Default, PartialEq)]
struct Track {
    bus: String,
    url: String,
    title: String,
    album: String,
}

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
fn program_icons<'a>(node: &'a Node, player: Option<&'a Player>) -> Vec<&'a str> {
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

/// Where a stream's sound goes, as its button shows it.
struct Place {
    naming: Naming,
    /// Pinned to a device other than the one in use.
    pinned_away: bool,
    /// Follows the device in use.
    follows: bool,
}

/// How a device reads on a program's button: a sink a recording reads is
/// what that output plays.
pub(super) fn device_naming(graph: &Graph, device: &Node, recording: bool) -> Naming {
    let mut naming = naming(graph, device);
    if recording && device.kind == NodeKind::Sink {
        naming.name = tr("What plays on {device}").replace("{device}", &naming.name);
        naming.short = tr("What plays on {device}").replace("{device}", &naming.short);
    }
    naming
}

pub(super) struct Program {
    pub(super) strip: Rc<Strip>,
    pub(super) node: Rc<Cell<GlobalId>>,
    recording: bool,
    audio: Weak<Audio>,
    icon: gtk::Image,
    /// The media player's previous, play/pause and next.
    previous: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
    route: gtk::MenuButton,
    route_icon: gtk::Image,
    route_word: gtk::Label,
    /// The route menu: its items, each with the node it chooses and its
    /// tick, the sections they show, and the node chosen.
    popover: gtk::Popover,
    items: gtk::Box,
    choices: RefCell<Vec<(String, gtk::Button, gtk::Image)>>,
    sections: RefCell<Vec<Section>>,
    chosen: RefCell<String>,
    /// Voz and its word, on a playing program.
    voice: Option<(gtk::ToggleButton, gtk::Label)>,
    keep: gtk::CheckButton,
    keep_label: gtk::Label,
    /// Why the output button waits while the voice filter plays the stream.
    filtered_note: gtk::Label,
    /// The stream's `object.serial` and the daemon's name for its program.
    serial: Cell<Option<u64>>,
    program: RefCell<String>,
    /// The bus name of the media player matched to it.
    player: RefCell<Option<String>>,
    /// The cover shown in place of the icon, the covers it comes from, and
    /// the track it is for or is waited for.
    cover: gtk::Image,
    covers: Rc<Covers>,
    track: RefCell<Track>,
    /// The device a recording reads, for its level.
    pub(super) source: Cell<Option<GlobalId>>,
    updating: Cell<bool>,
}

/// The tooltip and the accessible name of the route button for `place`,
/// with `{device}` and `{program}` to fill; only a playing stream goes
/// through the voice filter, `filtered`.
fn route_words(recording: bool, filtered: bool, place: &Place) -> (String, String) {
    match (recording, filtered, place.follows, place.pinned_away) {
        (_, true, _, _) => (
            tr("Plays on {device}, through the voice filter on the device in use"),
            tr("Output of {program}: {device}, through the voice filter on the device in use"),
        ),
        (false, _, true, _) => (
            tr("Plays on {device}, the device in use"),
            tr("Output of {program}: {device}, the device in use"),
        ),
        (true, _, true, _) => (
            tr("Records from {device}, the device in use"),
            tr("Input of {program}: {device}, the device in use"),
        ),
        (false, _, _, true) => (
            tr("Plays on {device}, chosen for {program}"),
            tr("Output of {program}: {device}, chosen for {program}"),
        ),
        (true, _, _, true) => (
            tr("Records from {device}, chosen for {program}"),
            tr("Input of {program}: {device}, chosen for {program}"),
        ),
        (false, ..) => (tr("Plays on {device}"), tr("Output of {program}: {device}")),
        (true, ..) => (
            tr("Records from {device}"),
            tr("Input of {program}: {device}"),
        ),
    }
}

/// The strip of the stream `node` holds, which writes through `audio`.
fn program_strip(audio: &Weak<Audio>, node: &Rc<Cell<GlobalId>>) -> Rc<Strip> {
    let (audio, node) = (audio.clone(), node.clone());
    Strip::new(false, move |write| {
        let node = node.get();
        send_audio(
            &audio,
            match write {
                Write::Volume(percent) => AudioCommand::SetVolume { node, percent },
                Write::Muted(muted) => AudioCommand::SetMuted { node, muted },
                Write::Channels(channels) => AudioCommand::SetChannels { node, channels },
                Write::Test(_) => return,
            },
        );
    })
}

/// The tool that says where a stream plays or records from and opens the
/// menu of where else: the button, its icon and word, the menu and the box
/// of its items.
fn route_button() -> (
    gtk::MenuButton,
    gtk::Image,
    gtk::Label,
    gtk::Popover,
    gtk::Box,
) {
    let icon = gtk::Image::new();
    let word = gtk::Label::new(None);
    let content = gtk::Box::builder().spacing(4).build();
    content.append(&icon);
    content.append(&word);
    content.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
    let items = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    let popover = gtk::Popover::builder()
        .child(&items)
        .has_arrow(false)
        .css_classes(["menu"])
        .build();
    let button = gtk::MenuButton::builder()
        .child(&content)
        .popover(&popover)
        .valign(gtk::Align::Center)
        .css_classes(["flat", "tool", "route"])
        .build();
    (button, icon, word, popover, items)
}

/// One of the media player's buttons, hidden until a player matches.
fn transport_button(icon: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .valign(gtk::Align::Center)
        .visible(false)
        .css_classes(["flat", "tool"])
        .build()
}

/// Voz, the tool that sends a playing stream through the voice filter, and
/// its word, which `strip` hides in a narrow window.
fn voice_tool(strip: &Strip) -> (gtk::ToggleButton, gtk::Label) {
    let (button, word) = mixer::tool("user-available-symbolic", &tr("Voice"), false);
    if let Some(image) = button
        .child()
        .and_then(|content| content.first_child())
        .and_downcast::<gtk::Image>()
    {
        image.set_from_gicon(&icon(&[
            "view-conversation-balloon-symbolic",
            "user-available-symbolic",
        ]));
    }
    button.add_css_class("voice");
    button.update_property(&[gtk::accessible::Property::Description(&tr(
        "Reduces noise, music and background sounds in this program",
    ))]);
    strip.add_word(&word);
    (button, word)
}

/// The program's icon and, hidden until it is read, the cover of what it
/// plays, both in `strip`'s lead.
fn lead_images(strip: &Strip) -> (gtk::Image, gtk::Image) {
    let icon = gtk::Image::builder()
        .pixel_size(LEAD_SIZE)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    strip.lead.append(&icon);
    let cover = gtk::Image::builder()
        .pixel_size(LEAD_SIZE)
        .valign(gtk::Align::Center)
        .visible(false)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["cover"])
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    strip.lead.append(&cover);
    (icon, cover)
}

/// The lines under a playing program's strip while Voz acts on it: the
/// mark that remembers Voz for the program, with its label, and why the
/// output button waits while the voice filter plays it.
fn voice_lines(strip: &Strip) -> (gtk::CheckButton, gtk::Label, gtk::Label) {
    let keep_label = gtk::Label::new(None);
    let keep = gtk::CheckButton::builder().child(&keep_label).build();
    let filtered_note = gtk::Label::builder()
        .label(tr(
            "With the voice highlighted, it plays on the device in use",
        ))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label", "voice-route"])
        .build();
    let below = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    below.append(&keep);
    below.append(&filtered_note);
    strip.below.append(&below);
    (keep, keep_label, filtered_note)
}

impl Program {
    pub(super) fn new(page: &Rc<Programs>, recording: bool) -> Rc<Self> {
        let node = Rc::new(Cell::new(0));
        let strip = program_strip(&page.audio, &node);
        let (lead, cover) = lead_images(&strip);

        let previous = transport_button("media-skip-backward-symbolic");
        let play = transport_button("media-playback-start-symbolic");
        let next = transport_button("media-skip-forward-symbolic");
        let (route, route_icon, route_word, popover, items) = route_button();
        let voice = (!recording).then(|| voice_tool(&strip));
        // Previous, play/pause, next, the route and Voz before Canais.
        let tools = [&previous, &play, &next].map(|button| button.upcast_ref::<gtk::Widget>());
        let voice_button = voice.as_ref().map(|(button, _)| button.upcast_ref());
        for tool in tools
            .into_iter()
            .chain([route.upcast_ref()])
            .chain(voice_button)
            .rev()
        {
            strip.tools.insert_child_after(tool, None::<&gtk::Widget>);
        }
        strip.set_words(page.words.get());

        let (keep, keep_label, filtered_note) = voice_lines(&strip);

        let program = Rc::new(Program {
            strip,
            node,
            recording,
            audio: page.audio.clone(),
            icon: lead,
            previous,
            play,
            next,
            route,
            route_icon,
            route_word,
            popover,
            items,
            choices: RefCell::default(),
            sections: RefCell::default(),
            chosen: RefCell::default(),
            voice,
            keep,
            keep_label,
            filtered_note,
            serial: Cell::new(None),
            program: RefCell::default(),
            player: RefCell::default(),
            cover,
            covers: page.covers.clone(),
            track: RefCell::default(),
            source: Cell::new(None),
            updating: Cell::new(false),
        });
        program.connect(page);
        program
    }

    fn connect(self: &Rc<Self>, page: &Rc<Programs>) {
        for (button, control) in [
            (&self.previous, Control::Previous),
            (&self.play, Control::PlayPause),
            (&self.next, Control::Next),
        ] {
            let (weak, players) = (Rc::downgrade(self), Rc::downgrade(&page.players));
            button.connect_clicked(move |_| {
                let (Some(program), Some(players)) = (weak.upgrade(), players.upgrade()) else {
                    return;
                };
                let bus = program.player.borrow().clone();
                if let Some(bus) = bus {
                    players.control(&bus, control);
                }
            });
        }

        if let Some((voice, _)) = &self.voice {
            let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
            voice.connect_toggled(move |voice| {
                let (Some(program), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else {
                    return;
                };
                program.voice_shown();
                let Some(serial) = program.serial.get().filter(|_| !program.updating.get()) else {
                    return;
                };
                let on = voice.is_active();
                send(&page.client, voice, Command::VoiceStream(serial, on));
            });
        }

        let (weak, client) = (Rc::downgrade(self), page.client.clone());
        self.keep.connect_toggled(move |keep| {
            let Some(program) = weak.upgrade() else {
                return;
            };
            let name = program.program.borrow().clone();
            if program.updating.get() || name.is_empty() {
                return;
            }
            if keep.is_active() {
                send(&client, keep, Command::VoiceProgram(name, true));
                return;
            }
            // Forgetting the program keeps Voz as it is for this stream.
            let voiced = program
                .voice
                .as_ref()
                .is_some_and(|(voice, _)| voice.is_active());
            if let Some(serial) = program.serial.get().filter(|_| voiced) {
                send(&client, keep, Command::VoiceStream(serial, true));
            }
            send(&client, keep, Command::VoiceProgram(name, false));
        });
    }

    /// Show the stream `node` of `graph` under `titles`, with Voz as the
    /// daemon's `state` has it.
    pub(super) fn show(
        self: &Rc<Self>,
        graph: &Graph,
        node: &Node,
        state: &State,
        player: Option<Player>,
        titles: &(String, String),
    ) {
        let voice = node.serial.and_then(|serial| {
            state
                .voice_streams
                .iter()
                .find(|stream| stream.serial == serial)
        });
        self.updating.set(true);
        self.node.set(node.id);
        self.serial.set(node.serial);
        let (name, detail) = titles;
        let label = if self.recording {
            tr("recording of {program}").replace("{program}", name)
        } else {
            name.clone()
        };
        self.strip.titles(name, "", &label);
        self.strip.show(graph.volume_of(node.id));
        show_icon(&self.icon, &program_icons(node, player.as_ref()));
        self.show_track(player.as_ref());
        self.show_player(player, name);
        let filtered = self.show_route(graph, node, name);
        if self.recording {
            self.show_listening(graph, name);
        } else {
            self.strip.media(detail);
        }
        self.show_voice(voice, state, name, filtered);
        self.updating.set(false);
    }

    /// What a recording by the program `name` listens to, on the line under
    /// its name: the microphone, or what an output plays.
    fn show_listening(&self, graph: &Graph, name: &str) {
        let source = self.source.get().and_then(|source| graph.node(source));
        let monitor = source.is_some_and(|source| source.kind == NodeKind::Sink);
        let line = source.map_or_else(String::new, |source| {
            let device = naming(graph, source).name;
            if monitor {
                tr("Recording what plays on {device}").replace("{device}", &device)
            } else {
                tr("Listening to {microphone}").replace("{microphone}", &device)
            }
        });
        self.strip.media(&line);
        let about = if monitor {
            tr("Volume of this recording: how much {program} hears of what plays")
        } else {
            tr("Volume of this recording: how much {program} hears of you")
        };
        self.strip.about(&about.replace("{program}", name));
    }

    /// The cover of what `player` plays in place of the icon, once read;
    /// the icon while there is none or it fails. A new track's cover takes
    /// the place of the last one when it is read, not before.
    fn show_track(self: &Rc<Self>, player: Option<&Player>) {
        let track = player.map_or_else(Track::default, |player| Track {
            bus: player.bus.clone(),
            url: player.art_url.clone(),
            title: player.title.clone(),
            album: player.album.clone(),
        });
        if *self.track.borrow() == track {
            return;
        }
        self.track.replace(track.clone());
        if track.url.is_empty() {
            self.show_cover(None, &track);
            return;
        }
        let (weak, covers) = (Rc::downgrade(self), self.covers.clone());
        glib::spawn_future_local(async move {
            let texture = covers.load(track.url.clone()).await;
            let Some(program) = weak.upgrade() else {
                return;
            };
            // Another track since: its own load shows its cover.
            if *program.track.borrow() == track {
                program.show_cover(texture.as_ref(), &track);
            }
        });
    }

    /// The cover `texture` of `track`, or the icon without one.
    fn show_cover(&self, texture: Option<&gdk::Texture>, track: &Track) {
        self.cover.set_paintable(texture);
        if texture.is_some() {
            let what = if track.album.is_empty() {
                &track.title
            } else {
                &track.album
            };
            self.cover
                .update_property(&[gtk::accessible::Property::Label(
                    &tr("Cover of {media}").replace("{media}", what),
                )]);
        }
        self.cover.set_visible(texture.is_some());
        self.icon.set_visible(texture.is_none());
    }

    /// Play/pause, with a `player`, for the program `name`; previous and
    /// next while it has a list to go through, each usable when it says so.
    fn show_player(&self, player: Option<Player>, name: &str) {
        self.play.set_visible(player.is_some());
        let listed = player
            .as_ref()
            .is_some_and(|player| player.can_go_previous || player.can_go_next);
        for (button, can, text) in [
            (
                &self.previous,
                player.as_ref().is_some_and(|player| player.can_go_previous),
                tr("Previous track in {program}"),
            ),
            (
                &self.next,
                player.as_ref().is_some_and(|player| player.can_go_next),
                tr("Next track in {program}"),
            ),
        ] {
            button.set_visible(listed);
            button.set_sensitive(can);
            let text = text.replace("{program}", name);
            button.set_tooltip_text(Some(&text));
            button.update_property(&[gtk::accessible::Property::Label(&text)]);
        }
        if let Some(player) = &player {
            let (icon, verb) = if player.playing {
                ("media-playback-pause-symbolic", tr("Pause {program}"))
            } else {
                ("media-playback-start-symbolic", tr("Play {program}"))
            };
            self.play.set_icon_name(icon);
            let verb = verb.replace("{program}", name);
            self.play.set_tooltip_text(Some(&verb));
            self.play
                .update_property(&[gtk::accessible::Property::Label(&verb)]);
        }
        self.player.replace(player.map(|player| player.bus));
    }

    /// Voz, as the daemon's `state` has the stream's `voice`, the mark that
    /// remembers it for the program `name`, and why the output button waits
    /// while the stream plays `filtered` through the voice filter.
    fn show_voice(&self, voice: Option<&VoiceStream>, state: &State, name: &str, filtered: bool) {
        let usable = voice_usable(state);
        let remembered = voice.is_some_and(|voice| state.voice_programs.contains(&voice.program));
        let program = voice.map(|voice| voice.program.clone()).unwrap_or_default();
        let cleaned = voice.is_some_and(|voice| voice.cleaned);
        if let Some((button, _)) = &self.voice {
            button.set_sensitive(usable && voice.is_some());
            button.set_active(cleaned);
            self.voice_shown();
            let label = tr("Highlight the voice in {program}").replace("{program}", name);
            button.update_property(&[gtk::accessible::Property::Label(&label)]);
            button.set_tooltip_text(Some(&format!(
                "{}\n{}",
                tr("Highlight the voice"),
                tr("Reduces noise, music and background sounds in this program")
            )));
        }
        // While the program is remembered the mark stays, so it can be
        // forgotten even with Voz off or unusable.
        let keeps = !self.recording && !program.is_empty() && (usable && cleaned || remembered);
        if keeps {
            let browser = BROWSERS.contains(&program.as_str());
            let (text, tip) = if browser {
                (
                    tr("Always highlight the voice in every tab of {program}"),
                    tr("Highlights the voice in every tab of {program}, now and next time"),
                )
            } else {
                (
                    tr("Always highlight the voice in {program}"),
                    tr("Highlights the voice in {program} every time it plays"),
                )
            };
            self.keep_label.set_text(&text.replace("{program}", name));
            self.keep
                .set_tooltip_text(Some(&tip.replace("{program}", name)));
            self.keep.set_active(remembered);
        }
        self.keep.set_visible(keeps);
        self.filtered_note.set_visible(filtered);
        self.strip.below.set_visible(keeps || filtered);
        self.program.replace(program);
    }

    /// "Voz ligada", filled, while the voice is highlighted.
    fn voice_shown(&self) {
        if let Some((button, word)) = &self.voice {
            word.set_text(&if button.is_active() {
                tr("Voice on")
            } else {
                tr("Voice")
            });
        }
    }

    /// Where it plays or records from now, on its button, and the menu of
    /// where else it can; whether it plays through the voice filter.
    fn show_route(&self, graph: &Graph, node: &Node, name: &str) -> bool {
        let in_use = if self.recording {
            graph.default_source()
        } else {
            graph.default_sink()
        };
        let pinned = graph.pinned_to(node.id).and_then(|id| graph.node(id));
        // Voz plays the stream through the filter, which plays on the device
        // in use, wherever the stream was sent.
        let filtered = !self.recording
            && graph.links_out_of(node.id).any(|link| {
                graph
                    .node(link.input_node)
                    .is_some_and(|sink| sink.name == FILTER_SINK)
            });
        let place = match (pinned.filter(|_| !filtered), in_use) {
            (Some(device), in_use) => Some(Place {
                naming: device_naming(graph, device, self.recording),
                pinned_away: in_use.is_none_or(|in_use| in_use.id != device.id),
                follows: false,
            }),
            (None, Some(in_use)) => Some(Place {
                naming: device_naming(graph, in_use, self.recording),
                pinned_away: false,
                follows: true,
            }),
            (None, None) => None,
        };
        self.source.set(
            self.recording
                .then(|| pinned.or(in_use).map(|node| node.id))
                .flatten(),
        );
        crate::processing::set_class(
            &self.route,
            "pinned",
            place.as_ref().is_some_and(|place| place.pinned_away),
        );
        self.route.set_sensitive(!filtered && place.is_some());
        self.show_place(place.as_ref(), filtered, name);
        self.chosen
            .replace(pinned.map(|device| device.name.clone()).unwrap_or_default());
        self.ticks();
        filtered
    }

    /// The route button for `place`, where the program `name` plays or
    /// records from, `filtered` through the voice filter.
    fn show_place(&self, place: Option<&Place>, filtered: bool, name: &str) {
        match place {
            Some(place) => {
                let naming = &place.naming;
                show_icon(&self.route_icon, naming.icons);
                self.route_word.set_text(&naming.short);
                let (tip, label) = route_words(self.recording, filtered, place);
                let named = if naming
                    .name
                    .to_lowercase()
                    .contains(&naming.short.to_lowercase())
                {
                    naming.name.clone()
                } else {
                    format!("{} ({})", naming.short, naming.name)
                };
                self.route.set_tooltip_text(Some(
                    &tip.replace("{device}", &naming.name)
                        .replace("{program}", name),
                ));
                self.route
                    .update_property(&[gtk::accessible::Property::Label(
                        &label.replace("{device}", &named).replace("{program}", name),
                    )]);
            }
            None => {
                self.route_icon.set_icon_name(None);
                self.route_word.set_text(&tr("None"));
                self.route.set_tooltip_text(None);
                let what = if self.recording {
                    tr("Input of {program}")
                } else {
                    tr("Output of {program}")
                };
                self.route
                    .update_property(&[gtk::accessible::Property::Label(
                        &what.replace("{program}", name),
                    )]);
            }
        }
    }

    /// The route menu's choices, rebuilt only when they change.
    pub(super) fn show_choices(self: &Rc<Self>, sections: &[Section]) {
        if *self.sections.borrow() == sections {
            return;
        }
        while let Some(child) = self.items.first_child() {
            self.items.remove(&child);
        }
        let mut choices = Vec::new();
        for (heading, section) in sections.iter().filter(|(_, section)| !section.is_empty()) {
            if !choices.is_empty() {
                self.items
                    .append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            if let Some(heading) = heading {
                self.items.append(
                    &gtk::Label::builder()
                        .label(heading)
                        .xalign(0.0)
                        .css_classes(["menu-heading", "caption-heading", "dim-label"])
                        .build(),
                );
            }
            for choice in section {
                let (button, tick) = self.choice(choice);
                self.items.append(&button);
                choices.push((choice.node.clone(), button, tick));
            }
        }
        self.choices.replace(choices);
        self.sections.replace(sections.to_vec());
        self.ticks();
    }

    /// One item of the route menu, a radio item to a screen reader: GTK
    /// 4.24 gives the items of a menu model no accessible name.
    fn choice(self: &Rc<Self>, choice: &Choice) -> (gtk::Button, gtk::Image) {
        let content = gtk::Box::builder().spacing(8).build();
        let image = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        if !choice.icons.is_empty() {
            image.set_from_gicon(&icon(choice.icons));
        }
        content.append(&image);
        content.append(
            &gtk::Label::builder()
                .label(&choice.label)
                .xalign(0.0)
                .hexpand(true)
                .build(),
        );
        let tick = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        content.append(&tick);
        let button = gtk::Button::builder()
            .accessible_role(gtk::AccessibleRole::MenuItemRadio)
            .child(&content)
            .css_classes(["flat", "menu-item"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&choice.label)]);
        let (weak, node) = (Rc::downgrade(self), choice.node.clone());
        button.connect_clicked(move |_| {
            if let Some(program) = weak.upgrade() {
                program.popover.popdown();
                program.choose(&node);
            }
        });
        (button, tick)
    }

    /// Send the program to the device named `node`, or back to the device in
    /// use for the empty name.
    fn choose(&self, node: &str) {
        let Some(audio) = self.audio.upgrade() else {
            return;
        };
        let device = if node.is_empty() {
            None
        } else {
            let graph = audio.graph();
            let found = graph.as_ref().and_then(|graph| {
                graph
                    .nodes()
                    .find(|each| each.kind.is_device() && each.name == node)
                    .map(|each| each.id)
            });
            match found {
                Some(id) => Some(id),
                None => return,
            }
        };
        let stream = self.node.get();
        audio.send(if self.recording {
            AudioCommand::RecordFrom { stream, device }
        } else {
            AudioCommand::PlayOn { stream, device }
        });
    }

    /// The tick on the choice in force.
    fn ticks(&self) {
        let chosen = self.chosen.borrow();
        for (node, button, tick) in self.choices.borrow().iter() {
            let on = *node == *chosen;
            tick.set_opacity(if on { 1.0 } else { 0.0 });
            button.update_state(&[gtk::accessible::State::Checked(if on {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
        }
    }

    pub(super) fn set_words(&self, shown: bool) {
        self.strip.set_words(shown);
    }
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
