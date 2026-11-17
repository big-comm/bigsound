//! Programas: every program playing or recording as a mixer strip, in the
//! order they started, with Sons do sistema at the end of Tocando agora.
//! Voz sends a playing program through the BigLinux microphone app's noise
//! filter, whose settings Destacar a voz shows while a program uses it.
mod cover;
mod program;
mod titles;

use crate::audio::Audio;
use crate::controls::{number_label, text, typed_number, Unit};
use crate::mixer::{Strip, Write};
use crate::mpris::{Player, Players};
use crate::naming::{icon, naming};
use crate::running;
use crate::tr;
use crate::voice::{send, VoiceCommand, VoiceLink};
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, NodeKind, Origin};
use bigsound_core::metadata::DEVICES;
use bigsound_core::state::State;
use bigsound_core::voice;
use bigsound_core::voice_filter::{readiness, Readiness, Status};
use cover::Covers;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use program::{device_naming, Program};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use titles::{numbered, program_name, titles};

/// One choice of a route menu: its label, its icons, and the node name it
/// sends the program to; the empty name follows the device in use.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Choice {
    label: String,
    icons: &'static [&'static str],
    node: String,
}

/// Whether Voz can act at all: not before the filter is read, nor without
/// BigSound's WirePlumber configuration or the microphone app. A filter
/// that failed can be asked again.
fn voice_usable(readiness: Option<&Readiness>) -> bool {
    matches!(
        readiness,
        Some(Readiness::Running | Readiness::Starting | Readiness::Off | Readiness::Failed(_))
    )
}

/// Voz of one playing stream, as its strip shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StreamVoice {
    /// Voz can act (see [`voice_usable`]).
    usable: bool,
    /// What identifies its program (see [`voice::program`]); empty for
    /// none.
    program: String,
    /// It plays through the filter while the filter runs.
    cleaned: bool,
    /// Its program is remembered.
    remembered: bool,
}

/// What Programas shows of Voz beside the strips: what it can do, the
/// filter's settings, and the programs whose voice is highlighted.
type VoiceShown = (Option<Readiness>, Option<Status>, Vec<String>);

/// One section of a route menu: its heading and its choices.
type Section = (Option<String>, Vec<Choice>);

/// The choices of a route menu for `nodes`, each named by the label `what`
/// gives it, with `{device}`, or by its name alone. Two devices of one kind
/// read apart by their product.
fn device_choices(
    graph: &Graph,
    nodes: &[&Node],
    what: impl Fn(&Node) -> Option<String>,
) -> Vec<Choice> {
    let namings: Vec<_> = nodes.iter().map(|node| naming(graph, node)).collect();
    nodes
        .iter()
        .zip(&namings)
        .map(|(node, naming)| {
            let twin = namings
                .iter()
                .filter(|other| other.name == naming.name)
                .count()
                > 1;
            let name = if twin && !naming.detail.is_empty() {
                format!("{} · {}", naming.name, naming.detail)
            } else {
                naming.name.clone()
            };
            Choice {
                label: what(node)
                    .map_or_else(|| name.clone(), |what| what.replace("{device}", &name)),
                icons: naming.icons,
                node: node.name.clone(),
            }
        })
        .collect()
}

/// The choices of the route menu of a playing or a recording program, with
/// BigSound's `state`.
fn route_sections(graph: &Graph, state: &State, recording: bool) -> Vec<Section> {
    let in_use = if recording {
        graph.default_source()
    } else {
        graph.default_sink()
    };
    let follow = in_use.map(|in_use| Choice {
        label: tr("Always the device in use (now {device})")
            .replace("{device}", &device_naming(graph, in_use, recording).name),
        icons: &[],
        node: String::new(),
    });
    let mut sections: Vec<Section> = vec![(None, follow.into_iter().collect())];
    if recording {
        let inputs = crate::devices::devices(graph, NodeKind::Source);
        sections.push((
            Some(tr("Microphones")),
            device_choices(graph, &inputs, |_| None),
        ));
        let outputs: Vec<&Node> = crate::devices::devices(graph, NodeKind::Sink)
            .into_iter()
            .filter(|sink| graph.has_monitor(sink.id))
            .collect();
        let what = |output: &Node| {
            Some(if running::recorded_unprocessed(state, &output.name) {
                tr("What plays on {device} (without BigSound's adjustments)")
            } else {
                tr("What plays on {device}")
            })
        };
        sections.push((
            Some(tr("What plays")),
            device_choices(graph, &outputs, what),
        ));
    } else {
        let outputs = crate::devices::devices(graph, NodeKind::Sink);
        sections.push((None, device_choices(graph, &outputs, |_| None)));
    }
    sections
}

/// The microphone app in a software store.
const MICROPHONE_STORE: &str = "appstream://br.com.biglinux.microphone";

/// The filter models, as the microphone app names them, and what they are
/// called here: Econômica, Máxima.
const MODELS: [&str; 2] = ["dfn3", "dpdfnet"];

fn send_audio(audio: &Weak<Audio>, command: AudioCommand) {
    if let Some(audio) = audio.upgrade() {
        audio.send(command);
    }
}

/// The programs playing: their own streams, without the filters and
/// loopbacks that play what others played, BigSound's own nodes, or
/// notification sounds, which Sons do sistema stands for. Oldest first.
pub(crate) fn playing(graph: &Graph) -> Vec<&Node> {
    let mut found: Vec<&Node> = graph
        .nodes()
        .filter(|node| {
            node.kind == NodeKind::PlaybackStream
                && node.described
                && node.client_id.is_some()
                && node.link_group.is_none()
                && !node.is_ours(&crate::audio::BIGSOUND)
                && !node.media_role.as_deref().is_some_and(|role| {
                    role.eq_ignore_ascii_case("notification") || role.eq_ignore_ascii_case("event")
                })
        })
        .collect();
    found.sort_by_key(|node| (node.serial.unwrap_or(u64::MAX), node.id));
    found
}

/// The programs recording, oldest first.
fn recording(graph: &Graph) -> Vec<&Node> {
    let mut found: Vec<&Node> = graph
        .recordings(&crate::audio::BIGSOUND)
        .iter()
        .filter_map(|recording| graph.node(recording.id))
        .collect();
    found.sort_by_key(|node| (node.serial.unwrap_or(u64::MAX), node.id));
    found
}

/// How wide the sections grow with the window, in logical pixels: a
/// strip's media line needs more room than a settings page's 600.
const PAGE_WIDTH: i32 = 1000;
/// Below this width the sections take all of it.
const PAGE_TIGHTENING: i32 = 700;

pub struct Programs {
    pub page: gtk::ScrolledWindow,
    /// Why Voz cannot act, when it cannot.
    pub banner: adw::Banner,
    /// Why the voice filter failed, as it said it.
    voice_error: gtk::Label,
    voice_error_group: adw::PreferencesGroup,
    playing: gtk::ListBox,
    nothing_playing: gtk::ListBoxRow,
    recording: gtk::ListBox,
    playing_strips: RefCell<Vec<Rc<Program>>>,
    recording_strips: RefCell<Vec<Rc<Program>>>,
    system: Rc<Strip>,
    voice_group: adw::PreferencesGroup,
    voice_about: gtk::Label,
    quality: adw::ToggleGroup,
    mono: gtk::CheckButton,
    intensity: gtk::Adjustment,
    /// BigSound's state as last shown: what recorders of each output hear.
    state: RefCell<State>,
    /// Voz as shown last beside the strips.
    voice_shown: RefCell<Option<VoiceShown>>,
    /// The page is in view: Voz is read again each time it comes into view.
    in_view: Cell<bool>,
    players: Rc<Players>,
    covers: Rc<Covers>,
    audio: Weak<Audio>,
    voice: Weak<VoiceLink>,
    words: Cell<bool>,
    updating: Cell<bool>,
}

/// The scrolled page and the column its sections go in, centered and
/// widening with the window up to [`PAGE_WIDTH`].
fn page_column() -> (gtk::ScrolledWindow, gtk::Box) {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    let clamp = adw::Clamp::builder()
        .maximum_size(PAGE_WIDTH)
        .tightening_threshold(PAGE_TIGHTENING)
        .child(&column)
        .build();
    let page = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();
    (page, column)
}

/// A mixer list with an accessible name.
fn mixer_list(name: &str) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list", "mixer"])
        .build();
    list.update_property(&[gtk::accessible::Property::Label(name)]);
    list
}

/// What the voice filter said when it failed, as text to copy, and the
/// group that shows it.
fn voice_error_group() -> (adw::PreferencesGroup, gtk::Label) {
    let voice_error = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .build();
    let group = adw::PreferencesGroup::builder()
        .title(tr("Voice filter error"))
        .visible(false)
        .build();
    group.add(&voice_error);
    (group, voice_error)
}

/// Sons do sistema: the strip of the desktop's alerts and notices.
fn system_strip(audio: &Rc<Audio>) -> Rc<Strip> {
    let audio = Rc::downgrade(audio);
    let system = Strip::new(false, move |write| {
        send_audio(
            &audio,
            match write {
                Write::Volume(percent) => AudioCommand::SetSystemSoundsVolume { percent },
                Write::Muted(muted) => AudioCommand::SetSystemSoundsMuted { muted },
                Write::Channels(channels) => AudioCommand::SetSystemSoundsChannels { channels },
                Write::Test(_) => return,
            },
        );
    });
    system.lead.append(
        &gtk::Image::builder()
            .gicon(&icon(&["preferences-system-notifications-symbolic"]))
            .pixel_size(20)
            .valign(gtk::Align::Center)
            .css_classes(["icon-tile", "large"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    system.titles(&tr("System sounds"), "", &tr("System sounds"));
    system.about(&tr("Alerts and notices of the desktop"));
    system
}

/// Tocando agora: its group, its list, and the row that says nothing plays,
/// with Sons do sistema at the end.
fn playing_group(system: &Strip) -> (adw::PreferencesGroup, gtk::ListBox, gtk::ListBoxRow) {
    let group = adw::PreferencesGroup::builder()
        .title(tr("Playing now"))
        .build();
    let playing = mixer_list(&tr("Playing now"));
    let nothing = tr("No program playing sound");
    let nothing_playing = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .child(
            &gtk::Label::builder()
                .label(&nothing)
                .wrap(true)
                .css_classes(["dim-label", "placeholder"])
                .build(),
        )
        .build();
    nothing_playing.update_property(&[gtk::accessible::Property::Label(&nothing)]);
    playing.append(&nothing_playing);
    playing.append(&system.row);
    group.add(&playing);
    (group, playing, nothing_playing)
}

/// The programs listening to the microphone or recording the sound: their
/// group and their list.
fn recording_group() -> (adw::PreferencesGroup, gtk::ListBox) {
    let title = tr("Programs listening to the microphone or recording the sound");
    let group = adw::PreferencesGroup::builder().title(&title).build();
    let recording = mixer_list(&title);
    recording.set_placeholder(Some(
        &gtk::Label::builder()
            .label(tr("No program recording"))
            .wrap(true)
            .css_classes(["dim-label", "placeholder"])
            .build(),
    ));
    group.add(&recording);
    (group, recording)
}

/// The settings of Destacar a voz, shown once while a program uses the
/// filter: its group, the line that says which programs, and the quality,
/// mono and intensity.
struct VoiceSettings {
    group: adw::PreferencesGroup,
    about: gtk::Label,
    quality: adw::ToggleGroup,
    mono: gtk::CheckButton,
    intensity: gtk::Adjustment,
}

fn voice_settings() -> VoiceSettings {
    let group = adw::PreferencesGroup::builder().visible(false).build();
    let (header, about) = voice_header();
    group.add(&header);
    let (quality_box, quality) = quality_toggles();
    let mono = gtk::CheckButton::with_label(&tr("Join both sides"));
    let mono_tip = tr("Joins both sides into one and uses half the processing");
    mono.set_tooltip_text(Some(&mono_tip));
    mono.update_property(&[
        gtk::accessible::Property::Label(&tr("Join both sides in the filter")),
        gtk::accessible::Property::Description(&mono_tip),
    ]);
    let (intensity_box, intensity) = intensity_line();
    let line = adw::WrapBox::builder()
        .child_spacing(18)
        .line_spacing(8)
        .css_classes(["voice-filter"])
        .build();
    line.append(&quality_box);
    line.append(&mono);
    line.append(&intensity_box);
    let filter = mixer_list(&tr("Settings of the voice highlighting of the programs"));
    filter.remove_css_class("mixer");
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .child(&line)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(&tr("Highlight the voice"))]);
    filter.append(&row);
    group.add(&filter);
    VoiceSettings {
        group,
        about,
        quality,
        mono,
        intensity,
    }
}

/// "Destacar a voz" and, under it, the line that says which programs.
fn voice_header() -> (gtk::Box, gtk::Label) {
    let heading = gtk::Box::builder().spacing(6).build();
    heading.append(
        &gtk::Image::builder()
            .gicon(&icon(&[
                "view-conversation-balloon-symbolic",
                "user-available-symbolic",
            ]))
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    heading.append(
        &gtk::Label::builder()
            .label(tr("Highlight the voice"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    let about = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .css_classes(["voice-header"])
        .tooltip_text(tr(
            "Reduces noise, music and background sounds in the programs with Voice on. Quality, intensity and mono apply to every program with its voice highlighted.",
        ))
        .build();
    header.append(&heading);
    header.append(&about);
    (header, about)
}

/// Qualidade: Econômica or Máxima, after its label.
fn quality_toggles() -> (gtk::Box, adw::ToggleGroup) {
    let quality = adw::ToggleGroup::builder()
        .css_classes(["small"])
        .valign(gtk::Align::Center)
        .build();
    for (name, label, tip) in [
        (MODELS[0], tr("Economy"), tr("Uses less processing")),
        (MODELS[1], tr("Maximum"), tr("Cleans the voice better")),
    ] {
        quality.add(
            adw::Toggle::builder()
                .name(name)
                .label(label)
                .tooltip(tip)
                .build(),
        );
    }
    quality
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&tr(
            "Quality of the voice highlighting of the programs",
        ))]);
    let line = gtk::Box::builder().spacing(8).build();
    line.append(&gtk::Label::new(Some(&tr("Quality"))));
    line.append(&quality);
    (line, quality)
}

/// Intensidade: the slider and the typed percentage, and their value.
fn intensity_line() -> (gtk::Box, gtk::Adjustment) {
    let intensity = gtk::Adjustment::new(0.0, 0.0, 100.0, 1.0, 10.0, 0.0);
    let scale = crate::scale::page_scale(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_adjustment(&intensity);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_width_request(120);
    scale.set_valign(gtk::Align::Center);
    let name = tr("Intensity of the voice highlighting of the programs");
    scale.update_property(&[gtk::accessible::Property::Label(&name)]);
    let value = number_label();
    value.set_valign(gtk::Align::Center);
    value.add_css_class("strip-value");
    let hint = gtk::Revealer::new();
    hint.set_halign(gtk::Align::End);
    typed_number((0.0, 100.0), 1.0, Unit::Percent, &value, &hint, &intensity);
    let (shown_value, shown_scale) = (value.downgrade(), scale.downgrade());
    let shown = move |adjustment: &gtk::Adjustment| {
        let (Some(value), Some(scale)) = (shown_value.upgrade(), shown_scale.upgrade()) else {
            return;
        };
        let percent = text(adjustment.value(), Unit::Percent);
        if !value.is_editing() {
            value.set_text(&percent);
        }
        value.update_property(&[gtk::accessible::Property::Label(
            &tr("{title}, in {unit}: {value}")
                .replace("{title}", &name)
                .replace("{unit}", &tr("percent"))
                .replace("{value}", &percent),
        )]);
        scale.update_property(&[gtk::accessible::Property::ValueText(&percent)]);
    };
    shown(&intensity);
    intensity.connect_value_changed(shown);
    let line = gtk::Box::builder().spacing(8).hexpand(true).build();
    line.append(&gtk::Label::new(Some(&tr("Intensity"))));
    line.append(&scale);
    let number = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    number.append(&value);
    number.append(&hint);
    line.append(&number);
    (line, intensity)
}

impl Programs {
    pub fn new(audio: &Rc<Audio>, link: &Weak<VoiceLink>) -> Rc<Self> {
        let (page, column) = page_column();
        let (voice_error_group, voice_error) = voice_error_group();
        column.append(&voice_error_group);
        let system = system_strip(audio);
        let (group, playing, nothing_playing) = playing_group(&system);
        column.append(&group);
        let voice = voice_settings();
        column.append(&voice.group);
        let (group, recording) = recording_group();
        column.append(&group);

        let programs = Rc::new(Programs {
            page,
            banner: adw::Banner::new(""),
            voice_error,
            voice_error_group,
            playing,
            nothing_playing,
            recording,
            playing_strips: RefCell::default(),
            recording_strips: RefCell::default(),
            system,
            voice_group: voice.group,
            voice_about: voice.about,
            quality: voice.quality,
            mono: voice.mono,
            intensity: voice.intensity,
            state: RefCell::default(),
            voice_shown: RefCell::default(),
            in_view: Cell::new(false),
            players: Players::new(),
            covers: Covers::new(),
            audio: Rc::downgrade(audio),
            voice: link.clone(),
            words: Cell::new(true),
            updating: Cell::new(false),
        });
        programs.connect();
        programs.show(audio.graph().as_ref());
        programs
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.quality.connect_active_name_notify(move |quality| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if let Some(model) = quality.active_name().filter(|_| !page.updating.get()) {
                send(
                    &page.voice,
                    quality,
                    VoiceCommand::Setting("model", model.into()),
                );
            }
        });
        let weak = Rc::downgrade(self);
        self.mono.connect_toggled(move |mono| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if !page.updating.get() {
                let channels = if mono.is_active() { "mono" } else { "stereo" };
                send(
                    &page.voice,
                    mono,
                    VoiceCommand::Setting("channels", channels.into()),
                );
            }
        });
        let weak = Rc::downgrade(self);
        self.intensity.connect_value_changed(move |intensity| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if !page.updating.get() {
                let percent = intensity.value().round().to_string();
                send(
                    &page.voice,
                    &page.page,
                    VoiceCommand::Setting("intensity", percent),
                );
            }
        });
        self.connect_banner();
        let weak = Rc::downgrade(self);
        self.players.connect_changed(move || {
            if let Some(page) = weak.upgrade() {
                if let Some(audio) = page.audio.upgrade() {
                    page.show(audio.graph().as_ref());
                }
            }
        });
    }

    /// The banner's button: ask the filter again, restart WirePlumber, or
    /// install the microphone app from the software store.
    fn connect_banner(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.banner.connect_button_clicked(move |banner| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let readiness = page
                .voice_shown
                .borrow()
                .as_ref()
                .and_then(|(r, _, _)| r.clone());
            match readiness {
                Some(Readiness::Failed(_)) => {
                    if let Some(link) = page.voice.upgrade() {
                        link.refresh(banner);
                    }
                    return;
                }
                Some(Readiness::NotLoaded) => {
                    crate::client::restart_wireplumber(banner);
                    return;
                }
                _ => {}
            }
            let context = WidgetExt::display(banner).app_launch_context();
            if let Err(error) =
                gio::AppInfo::launch_default_for_uri(MICROPHONE_STORE, Some(&context))
            {
                crate::show_error(
                    banner,
                    &tr("Could not open the software store"),
                    error.message(),
                );
            }
        });
    }

    /// Show a reading of the graph, or that there is none.
    pub fn show(self: &Rc<Self>, graph: Option<&Graph>) {
        let state = self.state.borrow().clone();
        let (playing, recording) = match graph {
            Some(graph) => (playing(graph), recording(graph)),
            None => (Vec::new(), Vec::new()),
        };
        self.rebuild(&self.playing_strips, &self.playing, &playing, false);
        self.rebuild(&self.recording_strips, &self.recording, &recording, true);
        self.nothing_playing.set_visible(playing.is_empty());
        let Some(graph) = graph else {
            self.system.show(None);
            return;
        };
        let link = self.voice.upgrade();
        if let Some(link) = &link {
            link.follow(&self.page, graph);
        }
        let filter = link.as_ref().and_then(|link| link.filter());
        let readiness = filter.as_ref().map(|filter| readiness(filter, graph));
        let usable = voice_usable(readiness.as_ref());
        let runtime = link.as_ref().and_then(|link| link.runtime(graph));
        let devices = graph.metadata(DEVICES);
        let stream_voice = |node: &Node| {
            let program = voice::program(node).unwrap_or_default().to_owned();
            StreamVoice {
                usable,
                cleaned: voice::cleaned(node, runtime.as_ref(), devices),
                remembered: !program.is_empty()
                    && devices.is_some_and(|devices| {
                        devices
                            .get(&voice::program_key(&program))
                            .map(String::as_str)
                            == Some(voice::CHOSEN)
                    }),
                program,
            }
        };
        let mut cleaned: Vec<String> = Vec::new();
        for node in &playing {
            let name = program_name(node, self.player_of(node).as_ref());
            if voice::cleaned(node, runtime.as_ref(), devices) && !cleaned.contains(&name) {
                cleaned.push(name);
            }
        }
        let status = filter.and_then(Result::ok);
        self.show_filter((readiness, status, cleaned));
        let sections = [
            route_sections(graph, &state, false),
            route_sections(graph, &state, true),
        ];
        for (strips, nodes, sections) in [
            (&self.playing_strips, &playing, &sections[0]),
            (&self.recording_strips, &recording, &sections[1]),
        ] {
            let players: Vec<_> = nodes.iter().map(|node| self.player_of(node)).collect();
            let recording = std::ptr::eq(strips, &self.recording_strips);
            let titles = numbered(
                nodes
                    .iter()
                    .zip(&players)
                    .map(|(node, player)| {
                        // A recording's own title is often the file it
                        // writes; its line says what it listens to instead.
                        if recording {
                            (program_name(node, player.as_ref()), String::new())
                        } else {
                            titles(node, player.as_ref())
                        }
                    })
                    .collect(),
            );
            for (((program, node), player), titles) in
                strips.borrow().iter().zip(nodes).zip(players).zip(&titles)
            {
                program.show(graph, node, &stream_voice(node), player, titles);
                program.show_choices(sections);
            }
        }
        self.system.show(graph.system_sounds().as_ref());
    }

    /// Strips for `nodes`, reusing those still there, in that order.
    fn rebuild(
        self: &Rc<Self>,
        strips: &RefCell<Vec<Rc<Program>>>,
        list: &gtk::ListBox,
        nodes: &[&Node],
        recording: bool,
    ) {
        let ids: Vec<GlobalId> = nodes.iter().map(|node| node.id).collect();
        let shown: Vec<GlobalId> = strips.borrow().iter().map(|p| p.node.get()).collect();
        if shown == ids {
            return;
        }
        let mut old: Vec<Rc<Program>> = strips.borrow_mut().drain(..).collect();
        for program in &old {
            list.remove(&program.strip.row);
        }
        for (position, id) in ids.iter().enumerate() {
            let program = match old.iter().position(|program| program.node.get() == *id) {
                Some(index) => old.remove(index),
                None => {
                    let program = Program::new(self, recording);
                    program.node.set(*id);
                    program
                }
            };
            // Before the placeholder and Sons do sistema in Tocando agora.
            list.insert(&program.strip.row, position as i32);
            strips.borrow_mut().push(program);
        }
    }

    /// BigSound's state: what recorders of each output hear.
    pub fn sync(self: &Rc<Self>, state: &State) {
        if *self.state.borrow() == *state {
            return;
        }
        self.state.replace(state.clone());
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    /// The filter was read again: show it.
    pub fn voice_changed(self: &Rc<Self>) {
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    /// Voz beside the strips, when it differs from what is shown: why it
    /// cannot act, and the settings of the filter while a program playing
    /// has its voice highlighted.
    fn show_filter(&self, shown: VoiceShown) {
        if self.voice_shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        let (readiness, status, cleaned) = &shown;
        self.updating.set(true);
        self.show_voice_banner(readiness.as_ref());
        self.voice_group.set_visible(
            voice_usable(readiness.as_ref()) && !cleaned.is_empty() && status.is_some(),
        );
        self.voice_about
            .set_text(&if *readiness == Some(Readiness::Starting) {
                tr("Starting the voice filter")
            } else {
                tr("Reduces noise and background sounds in {programs}")
                    .replace("{programs}", &cleaned.join(", "))
            });
        if let Some(status) = status {
            self.quality.set_active_name(
                MODELS
                    .contains(&status.model.as_str())
                    .then_some(status.model.as_str()),
            );
            self.mono.set_active(status.channels == "mono");
            self.intensity.set_value(f64::from(status.intensity));
        }
        self.updating.set(false);
        self.voice_shown.replace(Some(shown));
    }

    /// Why Voz cannot act, with the action that fixes it, and what the
    /// voice filter said when it failed.
    fn show_voice_banner(&self, readiness: Option<&Readiness>) {
        let (message, action) = match readiness {
            Some(Readiness::Missing(_)) => (
                tr("Highlighting the voice needs the BigLinux Microphone app."),
                gio::AppInfo::default_for_uri_scheme("appstream")
                    .is_some()
                    .then(|| tr("Install")),
            ),
            Some(Readiness::NotLoaded) => (
                tr("WirePlumber has not loaded BigSound's configuration, so the voice cannot be highlighted."),
                Some(tr("Restart WirePlumber")),
            ),
            Some(Readiness::Failed(_)) => (
                tr("The voice filter failed, so the voice cannot be highlighted."),
                Some(tr("Try again")),
            ),
            _ => (String::new(), None),
        };
        // A banner's title is markup.
        self.banner.set_title(&glib::markup_escape_text(&message));
        self.banner.set_button_label(action.as_deref());
        self.banner.set_revealed(!message.is_empty());
        let error = match readiness {
            Some(Readiness::Failed(why)) => why.as_str(),
            _ => "",
        };
        self.voice_error.set_text(error);
        self.voice_error_group.set_visible(!error.is_empty());
    }

    /// The media player of the program playing `node`, if one matches.
    fn player_of(&self, node: &Node) -> Option<Player> {
        let pid = node.process_id?;
        self.players
            .of_process(pid, node.media_name.as_deref().unwrap_or_default())
    }

    /// What the program playing `node` is called, as its strip names it.
    pub fn name_of(&self, node: &Node) -> String {
        program_name(node, self.player_of(node).as_ref())
    }

    /// Follow the media players while the page is in view, and forget
    /// their covers when it hides. Voz reads the filter again each time the
    /// page comes into view.
    pub fn follow_players(&self, on: bool) {
        self.players.follow(on);
        if on && !self.in_view.replace(true) {
            if let Some(link) = self.voice.upgrade() {
                link.refresh(&self.page);
            }
        }
        if !on {
            self.in_view.set(false);
            self.covers.clear();
        }
    }

    /// The nodes worth metering while this page shows: the programs playing
    /// now, and the devices the recordings read.
    pub fn metered(&self, graph: &Graph) -> Vec<(GlobalId, bool)> {
        let mut nodes: Vec<(GlobalId, bool)> = Vec::new();
        for program in self.playing_strips.borrow().iter() {
            let node = program.node.get();
            if graph
                .node(node)
                .is_some_and(|node| node.state == bigsound_audio::NodeState::Running)
            {
                nodes.push((node, false));
            }
        }
        for program in self.recording_strips.borrow().iter() {
            let Some(source) = program.source.get() else {
                continue;
            };
            let sink = graph
                .node(source)
                .is_some_and(|node| node.kind == NodeKind::Sink);
            if !nodes.contains(&(source, sink)) {
                nodes.push((source, sink));
            }
        }
        nodes
    }

    /// A reading of the sound arriving at `node`.
    pub fn level(&self, node: GlobalId, peak: f32) {
        for program in self.playing_strips.borrow().iter() {
            if program.node.get() == node {
                program.strip.level(peak);
            }
        }
        for program in self.recording_strips.borrow().iter() {
            if program.source.get() == Some(node) {
                program.strip.level(peak);
            }
        }
    }

    /// Clear the levels of the strips not in `metered`.
    pub fn silence_except(&self, metered: &[(GlobalId, bool)]) {
        let is_metered = |node: GlobalId| metered.iter().any(|(each, _)| *each == node);
        for program in self.playing_strips.borrow().iter() {
            if !is_metered(program.node.get()) {
                program.strip.silence();
            }
        }
        for program in self.recording_strips.borrow().iter() {
            if !program.source.get().is_some_and(is_metered) {
                program.strip.silence();
            }
        }
    }

    /// Show the tools' words, or only their icons in a narrow window.
    pub fn set_words(&self, shown: bool) {
        self.words.set(shown);
        for program in self
            .playing_strips
            .borrow()
            .iter()
            .chain(self.recording_strips.borrow().iter())
        {
            program.set_words(shown);
        }
        self.system.set_words(shown);
    }

    /// What the sidebar says: "5 playing · 1 using the microphone", and how
    /// many record the sound that plays.
    pub fn summary(graph: &Graph) -> String {
        let recordings = graph.recordings(&crate::audio::BIGSOUND);
        let listening = recordings
            .iter()
            .filter(|recording| matches!(recording.origin, Origin::Microphone(_)))
            .count();
        let counted = |count: usize, text: String| text.replace("{count}", &count.to_string());
        let mut parts = Vec::new();
        let playing = playing(graph).len();
        if playing > 0 {
            parts.push(counted(
                playing,
                gettextrs::ngettext("{count} playing", "{count} playing", playing as u32),
            ));
        }
        if listening > 0 {
            parts.push(counted(
                listening,
                gettextrs::ngettext(
                    "{count} using the microphone",
                    "{count} using the microphone",
                    listening as u32,
                ),
            ));
        }
        let recording = recordings.len() - listening;
        if recording > 0 {
            parts.push(counted(
                recording,
                gettextrs::ngettext(
                    "{count} recording the sound",
                    "{count} recording the sound",
                    recording as u32,
                ),
            ));
        }
        if parts.is_empty() {
            tr("No program playing")
        } else {
            parts.join(" · ")
        }
    }
}
