//! Cards that give no sound in this direction, or poor sound, and the
//! profile that would: the rows of "Cards to check" above the devices of
//! Sound outputs and Microphones.
//!
//! A card does one job at a time, its profile, and the profile decides
//! which outputs and inputs it publishes. These rows read the cause from
//! the graph and offer the profile that fixes it; a row stays until a
//! reading of the graph shows the card without the cause.
use super::device::send;
use crate::audio::Audio;
use crate::naming::{card_naming, phantom_profile, profile_naming, show_icon};
use crate::tr;
use bigsound_audio::{AudioCommand, Availability, GlobalId, Graph, NodeKind, Profile};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Why a card gives no sound, or poor sound, in one direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// Its profile gives neither an output nor an input.
    Off,
    /// Its profile gives only the other direction: an output-only profile
    /// seen from Microphones, a Bluetooth high-fidelity profile among them.
    OtherDirection,
    /// A Bluetooth card in its call profile, seen from Sound outputs: it plays in
    /// call quality while a profile the card ranks higher plays better.
    CallQuality,
    /// A Bluetooth card playing music, seen from Microphones: its microphone is
    /// off so the music plays better. Microphones offers it among the inputs,
    /// not among the cards to check.
    MicrophoneOff,
    /// The card marks its profile unavailable: nothing is plugged in for it,
    /// as an HDMI profile with no screen.
    Unplugged,
}

/// One card that needs another profile in this direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Silent {
    pub(crate) card: GlobalId,
    pub(crate) cause: Cause,
    /// The profile that gives this direction: its index and what it is for,
    /// as [`profile_naming`] says it. `None` only for [`Cause::Unplugged`]
    /// when no other profile can help.
    pub(super) fix: Option<(i32, String)>,
}

/// Whether `profile` gives an output (`kind` Sink) or an input (Source).
fn gives(profile: &Profile, kind: NodeKind) -> bool {
    if kind == NodeKind::Sink {
        profile.sinks > 0
    } else {
        profile.sources > 0
    }
}

/// The profile "Use" switches to: the other offered, real profile that gives
/// this direction and the card ranks highest, the lowest index between equals.
pub(crate) fn best_profile(
    graph: &Graph,
    card: GlobalId,
    active: i32,
    kind: NodeKind,
) -> Option<&Profile> {
    let device = graph.cards().find(|device| device.id == card);
    graph
        .profiles_of(card)
        .filter(|profile| {
            profile.index != active
                && profile.available.worth_offering()
                && gives(profile, kind)
                && !device.is_some_and(|device| phantom_profile(device, profile))
        })
        .min_by_key(|profile| (std::cmp::Reverse(profile.priority), profile.index))
}

/// The cards that need another profile for `kind`, by card id.
///
/// - The active profile gives this direction but is unavailable:
///   [`Cause::Unplugged`], with the best profile when there is one.
/// - A Bluetooth card's active profile plays and records, seen from the
///   output, while the best profile is ranked higher: [`Cause::CallQuality`].
/// - The active profile gives nothing in this direction and another
///   profile does: [`Cause::Off`] when it gives nothing at all,
///   [`Cause::MicrophoneOff`] for a Bluetooth card seen from the input,
///   else [`Cause::OtherDirection`]. With no profile to offer, the card
///   does what it can and no row is shown.
pub(crate) fn silent_cards(graph: &Graph, kind: NodeKind) -> Vec<Silent> {
    let mut cards: Vec<_> = graph.cards().collect();
    cards.sort_by_key(|card| card.id);
    let mut found = Vec::new();
    for card in cards {
        let Some(active) = graph.active_profile(card.id).and_then(|index| {
            graph
                .profiles_of(card.id)
                .find(|profile| profile.index == index)
        }) else {
            continue;
        };
        let best = best_profile(graph, card.id, active.index, kind);
        let bluetooth = card.bus.as_deref() == Some("bluetooth");
        let cause = if gives(active, kind) {
            if active.available == Availability::No {
                Some(Cause::Unplugged)
            } else if bluetooth
                && kind == NodeKind::Sink
                && active.sources > 0
                && best.is_some_and(|best| best.priority > active.priority)
            {
                Some(Cause::CallQuality)
            } else {
                None
            }
        } else if best.is_none() {
            None
        } else if active.sinks == 0 && active.sources == 0 {
            Some(Cause::Off)
        } else if bluetooth && kind == NodeKind::Source {
            Some(Cause::MicrophoneOff)
        } else {
            Some(Cause::OtherDirection)
        };
        if let Some(cause) = cause {
            found.push(Silent {
                card: card.id,
                cause,
                fix: best.map(|best| (best.index, profile_naming(card, best).usage)),
            });
        }
    }
    found
}

/// What the row says about `silent` in Sound outputs (`output`) or Microphones, in
/// plain words: the profile's name is the button's.
pub(super) fn cause_text(silent: &Silent, output: bool) -> String {
    match (silent.cause, output) {
        (Cause::Off, true) => tr("This sound output is off."),
        (Cause::Off, false) => tr("This sound input is off."),
        (Cause::OtherDirection, true) => tr("It only records now, so it plays no sound."),
        (Cause::OtherDirection, false) => tr("It only plays now, so it records no sound."),
        (Cause::MicrophoneOff, _) => tr("Off so the music plays better"),
        (Cause::CallQuality, _) => tr("It is set for conversation, so the sound is simpler."),
        (Cause::Unplugged, true) => tr("Nothing is plugged in where it plays now."),
        (Cause::Unplugged, false) => tr("Nothing is plugged in where it records now."),
    }
}

/// One card's row: its icon and name, the cause, and "Turn on" or "Use" with
/// the profile that fixes it.
struct Notice {
    card: Cell<GlobalId>,
    /// The index of the profile "Use" switches to.
    profile: Cell<Option<i32>>,
    row: gtk::ListBoxRow,
    tile: gtk::Image,
    title: gtk::Label,
    cause: gtk::Label,
    fix: gtk::Button,
}

impl Notice {
    fn new(audio: &Weak<Audio>) -> Rc<Self> {
        let notice = Rc::new(Notice {
            card: Cell::new(0),
            profile: Cell::new(None),
            row: gtk::ListBoxRow::builder()
                .activatable(false)
                .focusable(false)
                .build(),
            tile: gtk::Image::builder()
                .pixel_size(22)
                .valign(gtk::Align::Start)
                .css_classes(["icon-tile"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
            title: gtk::Label::builder().xalign(0.0).wrap(true).build(),
            // Selectable for copying with the pointer, and out of the focus
            // chain: a page shown with the focus inside the one it replaces
            // focuses its first focusable widget, and a focused selectable
            // label selects all of its text. The row's description carries
            // the cause to a screen reader.
            cause: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .focusable(false)
                .build(),
            fix: gtk::Button::builder().halign(gtk::Align::Start).build(),
        });
        notice.assemble();
        let (weak, audio) = (Rc::downgrade(&notice), audio.clone());
        notice.fix.connect_clicked(move |_| {
            let Some(notice) = weak.upgrade() else {
                return;
            };
            if let Some(profile) = notice.profile.get() {
                let card = notice.card.get();
                send(&audio, AudioCommand::ChooseProfile { card, profile });
            }
        });
        notice
    }

    /// Put the parts in the row: the card's icon, then its name, the cause
    /// and "Use" under one another. The button goes under the text, never
    /// beside it: a profile's name can be long enough to squeeze the cause
    /// to a word per line.
    fn assemble(&self) {
        let lines = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .build();
        lines.append(&self.title);
        lines.append(&self.cause);
        lines.append(&self.fix);
        let body = gtk::Box::builder()
            .spacing(12)
            .css_classes(["card-row", "notice-row"])
            .build();
        body.append(&self.tile);
        body.append(&lines);
        self.row.set_child(Some(&body));
    }

    fn show(&self, graph: &Graph, silent: &Silent, output: bool) {
        self.card.set(silent.card);
        let Some(card) = graph.card(silent.card) else {
            return;
        };
        let naming = card_naming(graph, card);
        let cause = cause_text(silent, output);
        self.title.set_text(&naming.name);
        self.cause.set_text(&cause);
        show_icon(&self.tile, naming.icons);
        self.row.update_property(&[
            gtk::accessible::Property::Label(&naming.name),
            gtk::accessible::Property::Description(&cause),
        ]);
        self.profile
            .set(silent.fix.as_ref().map(|(index, _)| *index));
        self.fix.set_visible(silent.fix.is_some());
        // The way back to sound stands out; a trade of quality for a
        // microphone, or the reverse, does not.
        crate::processing::set_class(
            &self.fix,
            "suggested-action",
            matches!(silent.cause, Cause::Off | Cause::Unplugged),
        );
        if let Some((_, profile)) = &silent.fix {
            // A card off is turned on; any other trade is named.
            if silent.cause == Cause::Off {
                self.fix.set_label(&tr("Turn on"));
                // A button names itself after its label by a relation,
                // which outranks a label, so that goes first.
                self.fix.reset_relation(gtk::AccessibleRelation::LabelledBy);
                self.fix.update_property(&[gtk::accessible::Property::Label(
                    &tr("Turn on {card}").replace("{card}", &naming.name),
                )]);
            } else {
                self.fix
                    .set_label(&tr("Use {profile}").replace("{profile}", profile));
                self.fix.reset_property(gtk::AccessibleProperty::Label);
            }
            let what = if silent.cause == Cause::CallQuality {
                tr(
                    "Puts {card} on {profile}, without the microphone. Change it back in Devices at any time.",
                )
            } else {
                tr("Puts {card} on {profile}. Change it back in Devices at any time.")
            };
            let what = what
                .replace("{card}", &naming.name)
                .replace("{profile}", profile);
            self.fix.set_tooltip_text(Some(&what));
            self.fix
                .update_property(&[gtk::accessible::Property::Description(&format!(
                    "{cause}. {what}"
                ))]);
        }
    }
}

/// "Cards to check": a row per card that needs another profile in this
/// direction, and the way to Devices.
pub(super) struct Notices {
    pub(super) group: adw::PreferencesGroup,
    list: gtk::ListBox,
    rows: RefCell<Vec<Rc<Notice>>>,
    kind: NodeKind,
    audio: Weak<Audio>,
}

impl Notices {
    pub(super) fn new(kind: NodeKind, audio: &Weak<Audio>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Cards to check"))
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label(&tr("Cards to check"))]);
        group.add(&list);
        let link = gtk::Button::builder()
            .label(tr("Every mode of each card, in Devices"))
            .halign(gtk::Align::Start)
            .action_name("app.cards-view")
            .css_classes(["link", "notice-link"])
            .build();
        group.add(&link);
        group.set_visible(false);
        Notices {
            group,
            list,
            rows: RefCell::default(),
            kind,
            audio: audio.clone(),
        }
    }

    /// Show the cards of `graph` that need another profile, or none while
    /// there is no reading.
    pub(super) fn show(&self, graph: Option<&Graph>) {
        let mut silent = graph.map_or_else(Vec::new, |graph| silent_cards(graph, self.kind));
        silent.retain(|each| each.cause != Cause::MicrophoneOff);
        let wanted: Vec<GlobalId> = silent.iter().map(|each| each.card).collect();
        let shown: Vec<GlobalId> = self
            .rows
            .borrow()
            .iter()
            .map(|row| row.card.get())
            .collect();
        if shown != wanted {
            let mut old: Vec<Rc<Notice>> = self.rows.borrow_mut().drain(..).collect();
            for notice in &old {
                self.list.remove(&notice.row);
            }
            for card in &wanted {
                let notice = match old.iter().position(|notice| notice.card.get() == *card) {
                    Some(index) => old.remove(index),
                    None => Notice::new(&self.audio),
                };
                notice.card.set(*card);
                self.list.append(&notice.row);
                self.rows.borrow_mut().push(notice);
            }
        }
        if let Some(graph) = graph {
            let output = self.kind == NodeKind::Sink;
            for (notice, each) in self.rows.borrow().iter().zip(&silent) {
                notice.show(graph, each, output);
            }
        }
        self.group.set_visible(!silent.is_empty());
    }

    /// The card whose "Use" has the keyboard focus.
    pub(super) fn focused_card(&self) -> Option<GlobalId> {
        self.rows
            .borrow()
            .iter()
            .find(|notice| notice.fix.has_focus())
            .map(|notice| notice.card.get())
    }

    /// Put the focus on the first fix shown; whether there was one.
    pub(super) fn focus_fix(&self) -> bool {
        self.rows
            .borrow()
            .iter()
            .find(|notice| notice.fix.is_visible())
            .is_some_and(|notice| notice.fix.grab_focus())
    }

    /// Whether a row for `card` is shown.
    pub(super) fn shows(&self, card: GlobalId) -> bool {
        self.rows
            .borrow()
            .iter()
            .any(|notice| notice.card.get() == card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Availability::{No, Unknown, Yes};
    use Cause::{CallQuality, MicrophoneOff, Off, OtherDirection, Unplugged};
    use NodeKind::{Sink, Source};
    use bigsound_audio::Device;

    /// A card's profiles: (index, name, sinks, sources, priority, available),
    /// as `pactl list cards` shows them.
    type Profiles = &'static [(i32, &'static str, u32, u32, i32, Availability)];

    /// An internal card, with ALSA's priorities: duplex above output only,
    /// Pro Audio last.
    const INTERNAL: Profiles = &[
        (0, "off", 0, 0, 0, Yes),
        (
            1,
            "output:analog-stereo+input:analog-stereo",
            1,
            1,
            6565,
            Yes,
        ),
        (2, "output:analog-stereo", 1, 0, 6500, Yes),
        (3, "input:analog-stereo", 0, 1, 65, Yes),
        (4, "pro-audio", 1, 1, 1, Unknown),
    ];
    /// A graphics card's HDMI with a screen plugged in, and without one.
    const HDMI_PLUGGED: Profiles = &[
        (0, "off", 0, 0, 0, Yes),
        (1, "output:hdmi-stereo", 1, 0, 5900, Yes),
        (2, "output:hdmi-surround", 1, 0, 800, Yes),
    ];
    const HDMI_EMPTY: Profiles = &[
        (0, "off", 0, 0, 0, Yes),
        (1, "output:hdmi-stereo", 1, 0, 5900, No),
        (2, "output:hdmi-surround", 1, 0, 800, No),
    ];
    /// A Bluetooth headset as bluez5 ranks it: A2DP above the call profile.
    const HEADSET: Profiles = &[
        (0, "off", 0, 0, 0, Yes),
        (1, "a2dp-sink", 1, 0, 16, Yes),
        (2, "headset-head-unit", 1, 1, 1, Yes),
    ];

    /// Put card `id` on the bus `bus`, with `profiles`, on `active`.
    fn put_card(graph: &mut Graph, id: GlobalId, bus: &str, active: i32, profiles: Profiles) {
        graph.upsert_device(Device {
            id,
            bus: Some(bus.to_owned()),
            ..Device::default()
        });
        for &(index, name, sinks, sources, priority, available) in profiles {
            let description = name.to_owned();
            let name = name.to_owned();
            let profile = Profile {
                index,
                name,
                description,
                available,
                priority,
                sinks,
                sources,
                devices: Vec::new(),
            };
            graph.upsert_profile(id, profile);
        }
        graph.set_active_profile(id, active);
    }

    /// The causes and fixes `silent_cards` finds for one card.
    fn found(
        bus: &str,
        active: i32,
        profiles: Profiles,
        kind: NodeKind,
    ) -> Vec<(Cause, Option<i32>)> {
        let mut graph = Graph::default();
        put_card(&mut graph, 40, bus, active, profiles);
        silent_cards(&graph, kind)
            .into_iter()
            .map(|silent| (silent.cause, silent.fix.map(|(index, _)| index)))
            .collect()
    }

    /// The detection rules and the best profile, case by case. Oracle: the
    /// rules in the docs of `silent_cards` and `best_profile`, applied to the
    /// profiles' priorities by hand.
    #[test]
    fn silent_card_table() {
        let none: [(Cause, Option<i32>); 0] = [];
        assert_eq!(
            found("pci", 0, INTERNAL, Sink),
            [(Off, Some(1))],
            "off, output"
        );
        assert_eq!(
            found("pci", 0, INTERNAL, Source),
            [(Off, Some(1))],
            "off, input"
        );
        assert_eq!(found("pci", 1, INTERNAL, Sink), none, "duplex, output");
        let output_only = found("pci", 2, INTERNAL, Source);
        assert_eq!(
            output_only,
            [(OtherDirection, Some(1))],
            "output only, input"
        );
        assert_eq!(found("pci", 2, INTERNAL, Sink), none, "output only, output");
        let input_only = found("pci", 3, INTERNAL, Sink);
        assert_eq!(
            input_only,
            [(OtherDirection, Some(1))],
            "input only, output"
        );
        let screen = found("pci", 0, HDMI_PLUGGED, Sink);
        assert_eq!(screen, [(Off, Some(1))], "HDMI off, a screen in");
        assert_eq!(
            found("pci", 0, HDMI_EMPTY, Sink),
            none,
            "HDMI off, no screen"
        );
        let empty = found("pci", 1, HDMI_EMPTY, Sink);
        assert_eq!(empty, [(Unplugged, None)], "HDMI on, no screen");
        assert_eq!(found("pci", 1, HDMI_PLUGGED, Source), none, "HDMI, input");
        assert_eq!(found("bluetooth", 1, HEADSET, Sink), none, "A2DP, output");
        let a2dp = found("bluetooth", 1, HEADSET, Source);
        assert_eq!(a2dp, [(MicrophoneOff, Some(2))], "A2DP, input");
        let call = found("bluetooth", 2, HEADSET, Sink);
        assert_eq!(call, [(CallQuality, Some(1))], "call profile, output");
        assert_eq!(
            found("bluetooth", 2, HEADSET, Source),
            none,
            "call profile, input"
        );
    }

    /// The highest priority wins, an unavailable profile never does, and
    /// equal priorities go to the lowest index whatever order they came in.
    #[test]
    fn best_profile_ranks_by_priority() {
        let mut graph = Graph::default();
        let profiles: Profiles = &[
            (0, "off", 0, 0, 0, Yes),
            (5, "late", 1, 0, 300, Yes),
            (3, "early", 1, 0, 300, Unknown),
            (9, "loudest", 1, 0, 900, No),
            (2, "quiet", 1, 0, 100, Yes),
        ];
        put_card(&mut graph, 7, "usb", 0, profiles);
        let best = best_profile(&graph, 7, 0, Sink).map(|profile| profile.index);
        assert_eq!(best, Some(3));
        assert_eq!(best_profile(&graph, 7, 0, Source), None);
    }

    /// Several cards come in card order, each with its own cause.
    #[test]
    fn silent_cards_in_card_order() {
        let mut graph = Graph::default();
        put_card(&mut graph, 90, "bluetooth", 1, HEADSET);
        put_card(&mut graph, 30, "pci", 2, INTERNAL);
        put_card(&mut graph, 60, "pci", 1, HDMI_PLUGGED);
        let found: Vec<GlobalId> = silent_cards(&graph, Source)
            .iter()
            .map(|silent| silent.card)
            .collect();
        assert_eq!(found, [30, 90]);
    }
}
