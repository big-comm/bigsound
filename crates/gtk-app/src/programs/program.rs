//! One playing program in Programas, as a card. Its lead is the program's
//! icon, or the cover of what its media player plays when the player names
//! a local file for it. Closed, it shows "→ TV" only while the program
//! plays away from the output in use. Open, it says where the program plays
//! with Trocar, the media player's previous, play/pause and next, "Destacar
//! a voz", which sends it through the voice filter, and "Sempre neste
//! programa", which remembers that for the program.
use super::card::{Card, LEAD_SIZE};
use super::cover::Covers;
use super::route::{self, RouteMenu, Section};
use super::sides::Sides;
use super::titles::program_icons;
use super::{send_audio, Programs, StreamVoice};
use crate::home::{feature_line, text};
use crate::mpris::{Control, Player};
use crate::naming::show_icon;
use crate::tr;
use crate::voice::{send, VoiceCommand};
use crate::volume_line::VolumeLine;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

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

/// The track whose cover a card shows or waits for: its player, the
/// cover's URI, its title and album.
#[derive(Clone, Debug, Default, PartialEq)]
struct Track {
    bus: String,
    url: String,
    title: String,
    album: String,
}

/// The media player's previous, play/pause and next, hidden until a player
/// matches the program.
struct Transport {
    line: gtk::Box,
    previous: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
}

impl Transport {
    fn new() -> Self {
        let button = |icon: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .valign(gtk::Align::Center)
                .css_classes(["circular"])
                .build()
        };
        let previous = button("media-skip-backward-symbolic");
        let play = button("media-playback-start-symbolic");
        play.add_css_class("media-play");
        let next = button("media-skip-forward-symbolic");
        let line = gtk::Box::builder()
            .spacing(14)
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        line.append(&previous);
        line.append(&play);
        line.append(&next);
        Transport {
            line,
            previous,
            play,
            next,
        }
    }
}

pub(super) struct Program {
    pub(super) card: Rc<Card>,
    pub(super) node: Rc<Cell<GlobalId>>,
    icon: gtk::Image,
    /// "→ TV", on the closed card, and the words on it.
    away: Rc<RouteMenu>,
    away_word: gtk::Label,
    /// "Tocando em: Alto-falantes", and Trocar beside it.
    place: gtk::Label,
    change: Rc<RouteMenu>,
    /// Why Trocar waits while the voice filter plays the stream.
    filtered_note: gtk::Label,
    transport: Transport,
    voice: gtk::Switch,
    /// "Sempre neste programa": its line, its switch and what it does.
    keep_line: gtk::Box,
    keep: gtk::Switch,
    keep_note: gtk::Label,
    /// The stream's `object.serial` and BigSound's name for its program.
    serial: Cell<Option<u64>>,
    program: RefCell<String>,
    /// The bus name of the media player matched to it.
    player: RefCell<Option<String>>,
    /// The cover shown in place of the icon, the covers it comes from, and
    /// the track it is for or is waited for.
    cover: gtk::Image,
    covers: Rc<Covers>,
    track: RefCell<Track>,
    updating: Cell<bool>,
}

/// The program's icon and, hidden until it is read, the cover of what it
/// plays, both in `lead`.
fn lead_images(lead: &gtk::Box) -> (gtk::Image, gtk::Image) {
    let icon = gtk::Image::builder()
        .pixel_size(LEAD_SIZE)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    lead.append(&icon);
    let cover = gtk::Image::builder()
        .pixel_size(LEAD_SIZE)
        .visible(false)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["cover"])
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    lead.append(&cover);
    (icon, cover)
}

/// "→ TV": the button of the closed card and the words on it.
fn away_button() -> (gtk::MenuButton, gtk::Label) {
    let word = gtk::Label::new(None);
    let button = gtk::MenuButton::builder()
        .child(&word)
        .valign(gtk::Align::Center)
        .css_classes(["flat", "route", "pinned"])
        .build();
    (button, word)
}

/// "Tocando em: …" with Trocar at its end: the line, its words and the
/// button.
fn place_line() -> (gtk::Box, gtk::Label, gtk::MenuButton) {
    let place = text(&[]);
    place.set_hexpand(true);
    let change = gtk::MenuButton::builder()
        .label(tr("Change"))
        .always_show_arrow(true)
        .valign(gtk::Align::Center)
        .build();
    let line = gtk::Box::builder().spacing(10).build();
    line.append(&place);
    line.append(&change);
    (line, place, change)
}

/// The menu `button` opens, of where the stream held in `node` can play.
fn route_menu(
    page: &Programs,
    node: &Rc<Cell<GlobalId>>,
    button: gtk::MenuButton,
) -> Rc<RouteMenu> {
    let (audio, node) = (page.audio.clone(), node.clone());
    RouteMenu::new(button, move |device| {
        route::send(&audio, node.get(), device, false);
    })
}

impl Program {
    // shape: declares a view
    pub(super) fn new(page: &Rc<Programs>) -> Rc<Self> {
        let node = Rc::new(Cell::new(0));
        let (audio, stream) = (page.audio.clone(), node.clone());
        let sides = Sides::new(move |channels| {
            let node = stream.get();
            send_audio(&audio, AudioCommand::SetChannels { node, channels });
        });
        let card = Card::new(VolumeLine::new(true, &page.audio), sides);
        card.set_narrow(page.narrow.get());
        let (icon, cover) = lead_images(&card.lead);

        let (away, away_word) = away_button();
        card.tools.append(&away);
        let (where_line, place, change) = place_line();
        let filtered_note = text(&["caption", "dim-label"]);
        filtered_note.set_text(&tr(
            "With the voice highlighted, it plays on the device in use",
        ));
        let transport = Transport::new();
        let (voice_line, voice, _) = feature_line(
            &tr("Highlight the voice"),
            &tr("Removes noise and background music · Voice filter"),
        );
        let (keep_line, keep, keep_note) = feature_line(&tr("Always in this program"), "");
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        let parts: [&gtk::Widget; 6] = [
            where_line.upcast_ref(),
            filtered_note.upcast_ref(),
            transport.line.upcast_ref(),
            separator.upcast_ref(),
            voice_line.upcast_ref(),
            keep_line.upcast_ref(),
        ];
        for part in parts.into_iter().rev() {
            card.open.prepend(part);
        }

        let program = Rc::new(Program {
            away: route_menu(page, &node, away),
            away_word,
            change: route_menu(page, &node, change),
            card,
            node,
            icon,
            place,
            filtered_note,
            transport,
            voice,
            keep_line,
            keep,
            keep_note,
            serial: Cell::new(None),
            program: RefCell::default(),
            player: RefCell::default(),
            cover,
            covers: page.covers.clone(),
            track: RefCell::default(),
            updating: Cell::new(false),
        });
        program.connect(page);
        program
    }

    fn connect(self: &Rc<Self>, page: &Rc<Programs>) {
        for (button, control) in [
            (&self.transport.previous, Control::Previous),
            (&self.transport.play, Control::PlayPause),
            (&self.transport.next, Control::Next),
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

        let (weak, link) = (Rc::downgrade(self), page.voice.clone());
        self.voice.connect_active_notify(move |voice| {
            let Some(program) = weak.upgrade() else {
                return;
            };
            if let Some(serial) = program.serial.get().filter(|_| !program.updating.get()) {
                send(
                    &link,
                    voice,
                    VoiceCommand::Stream(serial, voice.is_active()),
                );
            }
        });

        let (weak, link) = (Rc::downgrade(self), page.voice.clone());
        self.keep.connect_active_notify(move |keep| {
            let Some(program) = weak.upgrade() else {
                return;
            };
            let name = program.program.borrow().clone();
            if program.updating.get() || name.is_empty() {
                return;
            }
            if keep.is_active() {
                send(&link, keep, VoiceCommand::Program(name, true));
                return;
            }
            // Forgetting the program keeps the voice as it is for this stream.
            if let Some(serial) = program.serial.get().filter(|_| program.voice.is_active()) {
                send(&link, keep, VoiceCommand::Stream(serial, true));
            }
            send(&link, keep, VoiceCommand::Program(name, false));
        });
    }

    /// Show the stream `node` of `graph` under `titles`, with its `voice`
    /// and the `sections` of where it can play.
    pub(super) fn show(
        self: &Rc<Self>,
        graph: &Graph,
        node: &Node,
        (voice, player): (&StreamVoice, Option<Player>),
        titles: &(String, String),
        sections: &[Section],
    ) {
        self.updating.set(true);
        self.node.set(node.id);
        self.serial.set(node.serial);
        let (name, detail) = titles;
        self.card.titles(name, detail, name);
        let volume = graph.volume_of(node.id);
        self.card.volume.show(Some(node.id), volume);
        self.card.sides.show(volume, name);
        show_icon(&self.icon, &program_icons(node, player.as_ref()));
        self.show_track(player.as_ref());
        self.show_player(player, name);
        let filtered = route::filtered(graph, node);
        self.show_route(graph, node, (name, filtered), sections);
        self.show_voice(voice, name);
        self.updating.set(false);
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
        // A player kept only for the program's name has no bus to control.
        let player = player.filter(|player| !player.bus.is_empty());
        self.transport.line.set_visible(player.is_some());
        let listed = player
            .as_ref()
            .is_some_and(|player| player.can_go_previous || player.can_go_next);
        for (button, can, text) in [
            (
                &self.transport.previous,
                player.as_ref().is_some_and(|player| player.can_go_previous),
                tr("Previous track in {program}"),
            ),
            (
                &self.transport.next,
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
            let play = &self.transport.play;
            play.set_icon_name(icon);
            let verb = verb.replace("{program}", name);
            play.set_tooltip_text(Some(&verb));
            play.update_property(&[gtk::accessible::Property::Label(&verb)]);
        }
        self.player.replace(player.map(|player| player.bus));
    }

    /// Where the program `name` plays now, "→ TV" while that is not the
    /// output in use, and the menus of where else it can; a `filtered`
    /// stream plays through the voice filter, and Trocar waits.
    fn show_route(
        self: &Rc<Self>,
        graph: &Graph,
        node: &Node,
        (name, filtered): (&str, bool),
        sections: &[Section],
    ) {
        let (place, chosen) = route::place(graph, node, false, filtered);
        let away = place.as_ref().filter(|place| place.away);
        self.card.tools.set_visible(away.is_some());
        if let Some(place) = away {
            let button = &self.away.button;
            let word = tr("→ {device}").replace("{device}", &place.naming.short);
            if self.away_word.text() != word {
                self.away_word.set_text(&word);
            }
            let said = tr("Play on: {device}").replace("{device}", &place.naming.name);
            button.set_tooltip_text(Some(&said));
            button.update_property(&[gtk::accessible::Property::Label(&said)]);
        }
        let device = place
            .as_ref()
            .map_or_else(|| tr("None"), |place| place.naming.name.clone());
        let said = glib::markup_escape_text(&tr("Playing on: {device}")).replace(
            "{device}",
            &format!("<b>{}</b>", glib::markup_escape_text(&device)),
        );
        if self.place.label() != said {
            self.place.set_markup(&said);
        }
        self.change.set_usable(!filtered && place.is_some());
        self.change
            .button
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Change where {program} plays").replace("{program}", name),
            )]);
        self.filtered_note.set_visible(filtered);
        self.away.show(sections, &chosen);
        self.change.show(sections, &chosen);
    }

    /// "Destacar a voz" of the stream, as `voice` says, and "Sempre neste
    /// programa", which remembers it for the program `name`.
    fn show_voice(&self, voice: &StreamVoice, name: &str) {
        let StreamVoice {
            usable,
            program,
            cleaned,
            remembered,
        } = voice.clone();
        self.voice
            .set_sensitive(usable && !program.is_empty() && self.serial.get().is_some());
        big_gtk_kit::switch::set_active(&self.voice, cleaned);
        self.voice
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Highlight the voice in {program}").replace("{program}", name),
            )]);
        let browser = BROWSERS.contains(&program.as_str());
        let (label, note) = if browser {
            (
                tr("Always highlight the voice in every tab of {program}"),
                tr("Highlights the voice in every tab of {program}, now and next time"),
            )
        } else {
            (
                tr("Always highlight the voice in {program}"),
                tr("Highlights the voice every time it plays"),
            )
        };
        let note = note.replace("{program}", name);
        if self.keep_note.text() != note {
            self.keep_note.set_text(&note);
        }
        self.keep.update_property(&[
            gtk::accessible::Property::Label(&label.replace("{program}", name)),
            gtk::accessible::Property::Description(&note),
        ]);
        // While the program is remembered the switch stays usable, so it can
        // be forgotten even with the voice plain or the filter unusable. The
        // switch too, so a screen reader hears it unavailable.
        let keeps = !program.is_empty() && (usable && cleaned || remembered);
        self.keep_line.set_sensitive(keeps);
        self.keep.set_sensitive(keeps);
        big_gtk_kit::switch::set_active(&self.keep, remembered);
        self.program.replace(program);
    }
}
