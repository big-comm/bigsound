//! The Saída and Entrada pages: every output or input of the machine as a
//! mixer strip, in the system's order. The radio puts one in use; ⌄ opens the
//! volume of each channel, the socket, on an input its filters, the extra
//! delay and, on HDMI, the formats the receiver decodes.
//! Above them, a card that gives no sound here and the profile that would.
//! Entrada adds the filters of every microphone and what each output
//! plays, for recording.
mod calibration;
mod chain;
mod device;
mod every_microphone;
mod headphone_correction;
mod hearing_test;
mod leveling;
pub(crate) mod listen_back;
mod microphone_off;
mod silent;
mod together;

use crate::audio::Audio;
use crate::client::Client;
use crate::mixer::{self, Strip, Write};
use crate::naming::{naming, show_icon};
use crate::running;
use crate::silence::{self, ProgramName};
use crate::targets::ORIGINAL;
use crate::tr;
use bigsound_audio::{AudioCommand, ClipMarks, GlobalId, Graph, Node, NodeKind};
use bigsound_core::state::State;
use device::{send, Device};
use every_microphone::EveryMicrophone;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use microphone_off::MicrophonesOff;
use silent::Notices;
pub(crate) use silent::{silent_cards, Cause};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use together::Together;

/// The BigLinux microphone app: voice detection, echo cancelling and the
/// microphone test.
const MICROPHONE_APP: &str = "br.com.biglinux.microphone.desktop";

/// Whether the microphone app is installed: its desktop file in an XDG data
/// directory, without parsing every installed one.
fn microphone_installed() -> bool {
    std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .any(|dir| dir.join("applications").join(MICROPHONE_APP).is_file())
}

/// The microphone app, when it is installed.
pub(crate) fn microphone_app() -> Option<gio::AppInfo> {
    gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(MICROPHONE_APP))
}

/// The outputs or inputs a person chooses between: sound cards and
/// Bluetooth, in the system's order (by card, then by its socket). Filters
/// and other virtual nodes are the processing of somebody's chain, not a
/// place to send sound.
pub fn devices(graph: &Graph, kind: NodeKind) -> Vec<&Node> {
    let mut found: Vec<&Node> = graph
        .nodes()
        .filter(|node| {
            node.kind == kind
                && node.described
                && !node.virtual_node
                && node.link_group.is_none()
                && !node.is_ours(&crate::audio::BIGSOUND)
        })
        .collect();
    found.sort_by_key(|node| {
        (
            node.device_id.unwrap_or(GlobalId::MAX),
            node.card_profile_device.unwrap_or_default(),
            node.serial.unwrap_or_default(),
            node.id,
        )
    });
    found
}

/// The names programs record under, for the ones recording what `sink` plays.
fn recorded_by(graph: &Graph, sink: GlobalId) -> Vec<String> {
    let mut who: Vec<String> = Vec::new();
    for recording in graph.recordings(&crate::audio::BIGSOUND) {
        let from_here = graph.links_into(recording.id).any(|link| {
            link.output_node == sink
                && graph
                    .port(link.output_port)
                    .is_some_and(|port| port.monitor)
        });
        if from_here && !who.contains(&recording.who) {
            who.push(recording.who);
        }
    }
    who
}

/// Whether a program records from this input now.
fn recorded(graph: &Graph, source: GlobalId) -> bool {
    graph
        .recordings(&crate::audio::BIGSOUND)
        .iter()
        .any(|recording| recording.from == Some(source))
}

/// What one output plays, as a strip in Entrada: its monitor's volume, which
/// is how loud a program recording it hears it.
struct Monitor {
    strip: Rc<Strip>,
    tile: gtk::Image,
    node: Rc<Cell<GlobalId>>,
}

impl Monitor {
    fn new(page: &Devices) -> Self {
        let node = Rc::new(Cell::new(0));
        let strip = {
            let (audio, node) = (page.audio.clone(), node.clone());
            Strip::new(false, move |write| {
                let node = node.get();
                let command = match write {
                    Write::Volume(percent) => AudioCommand::SetMonitorVolume { node, percent },
                    Write::Muted(muted) => AudioCommand::SetMonitorMuted { node, muted },
                    Write::Channels(channels) => {
                        AudioCommand::SetMonitorChannels { node, channels }
                    }
                    Write::Test(_) => return,
                };
                send(&audio, command);
            })
        };
        let tile = gtk::Image::builder()
            .pixel_size(20)
            .valign(gtk::Align::Center)
            .css_classes(["icon-tile"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        strip.lead.append(&tile);
        strip.set_words(page.words.get());
        strip.about(&tr("Choose it as the input of a program in Programs"));
        Monitor { strip, tile, node }
    }

    /// Show the output `node`, whose recorders hear it `unprocessed`, that
    /// is without BigSound's adjustments.
    fn show(&self, graph: &Graph, node: &Node, unprocessed: bool) {
        self.node.set(node.id);
        let naming = naming(graph, node);
        let who = recorded_by(graph, node.id);
        let mut details = Vec::new();
        if unprocessed {
            details.push(tr("without BigSound's adjustments"));
        }
        if !who.is_empty() {
            details.push(tr("Recorded now by {programs}").replace("{programs}", &who.join(", ")));
        }
        let detail = details.join(" · ");
        self.strip.titles(
            &naming.name,
            &detail,
            &tr("What plays on {device}").replace("{device}", &naming.name),
        );
        show_icon(&self.tile, naming.icons);
        self.strip.show(graph.monitor_volume_of(node.id));
    }
}

/// The list of outputs, or of inputs, and the placeholder that says why it
/// is empty.
fn device_list(output: bool) -> (gtk::ListBox, gtk::Label) {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list", "mixer"])
        .build();
    list.update_property(&[
        gtk::accessible::Property::Label(&if output {
            tr("Output in use")
        } else {
            tr("Input in use")
        }),
        gtk::accessible::Property::Description(&if output {
            tr("Programs play on the device in use, unless you choose another in Programs")
        } else {
            tr("Programs record from the device in use, unless you choose another in Programs")
        }),
    ]);
    let placeholder = gtk::Label::builder()
        .wrap(true)
        .css_classes(["dim-label", "placeholder"])
        .build();
    list.set_placeholder(Some(&placeholder));
    (list, placeholder)
}

/// A group holding `row` alone, in a list of its own.
fn row_group(row: &impl IsA<gtk::Widget>) -> adw::PreferencesGroup {
    let holder = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    holder.append(row);
    let group = adw::PreferencesGroup::new();
    group.add(&holder);
    group
}

/// The row that opens the BigLinux Microphone app.
fn microphone_row() -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(tr("Open the Microphone app"))
        .activatable(true)
        .tooltip_text(tr(
            "Voice detection, echo cancelling and the microphone test",
        ))
        .build();
    row.add_prefix(&crate::icon_tile(&gio::ThemedIcon::new(
        "audio-input-microphone-symbolic",
    )));
    row.add_suffix(
        &gtk::Image::builder()
            .icon_name("send-to-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row.connect_activated(|row| {
        let Some(app) = microphone_app() else {
            return;
        };
        let context = WidgetExt::display(row).app_launch_context();
        if let Err(error) = app.launch(&[], Some(&context)) {
            crate::show_error(
                row,
                &tr("Could not open the Microphone app"),
                error.message(),
            );
        }
    });
    row
}

/// Saída or Entrada.
pub struct Devices {
    pub page: adw::PreferencesPage,
    kind: NodeKind,
    list: gtk::ListBox,
    placeholder: gtk::Label,
    devices: RefCell<Vec<Rc<Device>>>,
    /// The cards that need another profile in this direction.
    notices: Notices,
    /// The card whose "Usar" had the focus when its row went: the focus goes
    /// to its device once the device appears.
    handoff: Cell<Option<GlobalId>>,
    /// The group every radio joins, never shown: a lone device still draws
    /// a radio rather than a check box.
    radios: gtk::CheckButton,
    /// Saída's "Tocar em mais de um lugar ao mesmo tempo…".
    together: Option<Rc<Together>>,
    /// Entrada's "O som que toca, para gravação".
    monitors: Option<(adw::ExpanderRow, RefCell<Vec<Monitor>>)>,
    /// Entrada's headphone microphones kept off, under the inputs.
    microphones: Option<MicrophonesOff>,
    /// Entrada's "Filtros de todos os microfones".
    every_microphone: Option<Rc<EveryMicrophone>>,
    audio: Weak<Audio>,
    /// Names a program in the reply of "Testar o som".
    pub(super) program_name: ProgramName,
    client: Weak<Client>,
    /// BigSound's state as the page last showed it: the output asked
    /// "Parece um fone?" about, and what recorders of each output hear.
    state: RefCell<State>,
    /// The devices whose sound reached full scale, until the person clears
    /// the mark: inputs, and the output in use playing Som original.
    marks: RefCell<ClipMarks>,
    words: Cell<bool>,
}

impl Devices {
    pub fn new(
        kind: NodeKind,
        (audio, program_name): (&Rc<Audio>, &ProgramName),
        client: &Weak<Client>,
    ) -> Rc<Self> {
        let output = kind == NodeKind::Sink;
        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder()
            .title(if output {
                tr("Play on")
            } else {
                tr("Record from")
            })
            .build();
        let (list, placeholder) = device_list(output);
        group.add(&list);
        // Above the devices, where a person missing one looks first.
        let notices = Notices::new(kind, &Rc::downgrade(audio));
        page.add(&notices.group);
        page.add(&group);
        // At the end of the outputs it chooses between.
        let together = output.then(|| Together::new(client));
        if let Some(together) = &together {
            page.add(&together.group);
        }
        // Under the microphones it covers, each of which can have its own.
        let every_microphone = (!output).then(|| EveryMicrophone::new(client));
        if let Some(every_microphone) = &every_microphone {
            page.add(&every_microphone.group);
        }

        let monitors = (!output).then(|| {
            let expander = adw::ExpanderRow::builder()
                .title(tr("The sound that plays, for recording"))
                .subtitle(tr("To record it, choose the program's input in Programs"))
                .build();
            expander.set_tooltip_text(Some(&tr(
                "Programs such as OBS can record what plays on each output. Mute an output here so they record silence.",
            )));
            page.add(&row_group(&expander));
            (expander, RefCell::new(Vec::new()))
        });
        if !output && microphone_installed() {
            page.add(&row_group(&microphone_row()));
        }

        let devices = Rc::new(Devices {
            page,
            kind,
            list,
            placeholder,
            devices: RefCell::default(),
            notices,
            handoff: Cell::new(None),
            radios: gtk::CheckButton::new(),
            together,
            monitors,
            microphones: (!output).then(|| MicrophonesOff::new(&Rc::downgrade(audio))),
            every_microphone,
            audio: Rc::downgrade(audio),
            program_name: program_name.clone(),
            client: client.clone(),
            state: RefCell::default(),
            marks: RefCell::default(),
            words: Cell::new(true),
        });
        if let Some(together) = &devices.together {
            let weak = Rc::downgrade(&devices);
            together.connect_open(move || {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                if let Some(audio) = page.audio.upgrade() {
                    page.show(audio.graph().as_ref());
                }
                page.focus(silence::FOCUS_DEVICES);
            });
        }
        devices.show(audio.graph().as_ref());
        devices
    }

    /// Show a reading of the graph, or that there is none.
    pub fn show(self: &Rc<Self>, graph: Option<&Graph>) {
        let output = self.kind == NodeKind::Sink;
        let Some(graph) = graph else {
            self.placeholder.set_text(&tr(
                "The sound server is not answering. BigSound tries again on its own.",
            ));
            self.rebuild(&[]);
            self.notices.show(None);
            if let Some(microphones) = &self.microphones {
                microphones.show(&self.list, None, true);
            }
            return;
        };
        self.placeholder.set_text(&if output {
            tr("No sound output")
        } else {
            tr("No sound input")
        });
        let nodes = devices(graph, self.kind);
        let ids: Vec<GlobalId> = nodes.iter().map(|node| node.id).collect();
        let shown: Vec<GlobalId> = self.devices.borrow().iter().map(|d| d.node.get()).collect();
        let moved = shown != ids;
        if moved {
            self.rebuild(&ids);
        }
        if let Some(microphones) = &self.microphones {
            microphones.show(&self.list, Some(graph), moved);
        }
        let in_use = if output {
            graph.default_sink()
        } else {
            graph.default_source()
        }
        .map(|node| node.id);
        let state = self.state.borrow();
        let mut marks = self.marks.borrow_mut();
        // A node id is reused once its node goes: no mark outlives it.
        marks.keep_only(&ids);
        let choosing = self
            .together
            .as_ref()
            .is_some_and(|together| together.choosing(&state));
        let mut checked = 0;
        for (device, node) in self.devices.borrow().iter().zip(&nodes) {
            device.show(graph, node, in_use == Some(node.id), &state);
            if !device.clips() {
                marks.reset(node.id);
            }
            device.show_clip(marks.is_marked(node.id));
            let plays = in_use == Some(node.id) || state.multi_output.outputs.contains(&node.name);
            checked += usize::from(plays);
            device.show_together(choosing, plays, &naming(graph, node).name);
        }
        if let Some(together) = &self.together {
            together.show(&state, nodes.len(), checked);
        }
        drop((state, marks));
        self.show_notices(graph);
        self.show_monitors(graph);
    }

    /// Entrada's strips of what each output plays, for recording.
    fn show_monitors(&self, graph: &Graph) {
        if let Some((expander, monitors)) = &self.monitors {
            let outputs = devices(graph, NodeKind::Sink);
            let mut monitors = monitors.borrow_mut();
            let current: Vec<GlobalId> = monitors.iter().map(|m| m.node.get()).collect();
            let wanted: Vec<GlobalId> = outputs.iter().map(|node| node.id).collect();
            if current != wanted {
                for monitor in monitors.drain(..) {
                    expander.remove(&monitor.strip.row);
                }
                for _ in &outputs {
                    let monitor = Monitor::new(self);
                    expander.add_row(&monitor.strip.row);
                    monitors.push(monitor);
                }
            }
            let state = self.state.borrow();
            for (monitor, node) in monitors.iter().zip(&outputs) {
                let unprocessed = running::recorded_unprocessed(&state, &node.name);
                monitor.show(graph, node, unprocessed);
            }
            expander.set_visible(!outputs.is_empty());
        }
    }

    /// The cards that need another profile. When the row whose button had
    /// the focus goes, a card to check or a microphone kept off, the focus
    /// follows the card to its device, which can appear a reading later
    /// than the profile changes.
    fn show_notices(&self, graph: &Graph) {
        let microphones = self.microphones.as_ref();
        let leaving = self
            .notices
            .focused_card()
            .or_else(|| microphones.and_then(MicrophonesOff::focused_card));
        self.notices.show(Some(graph));
        let offered = |card: GlobalId| {
            self.notices.shows(card) || microphones.is_some_and(|rows| rows.shows(card))
        };
        if let Some(card) = leaving.filter(|card| !offered(*card)) {
            self.handoff.set(Some(card));
        }
        let Some(card) = self.handoff.get() else {
            return;
        };
        if offered(card) {
            self.handoff.set(None);
            return;
        }
        let devices = self.devices.borrow();
        let arrived = devices.iter().find(|device| {
            graph
                .node(device.node.get())
                .is_some_and(|node| node.device_id == Some(card))
        });
        if let Some(device) = arrived {
            self.handoff.set(None);
            device.focus();
        }
    }

    /// Strips for `ids`, reusing those still there, in that order.
    fn rebuild(self: &Rc<Self>, ids: &[GlobalId]) {
        let mut old: Vec<Rc<Device>> = self.devices.borrow_mut().drain(..).collect();
        for device in &old {
            self.list.remove(&device.strip.row);
        }
        for id in ids {
            let device = match old.iter().position(|device| device.node.get() == *id) {
                Some(index) => old.remove(index),
                None => {
                    let device = Device::new(self);
                    device.node.set(*id);
                    device
                }
            };
            self.list.append(&device.strip.row);
            self.devices.borrow_mut().push(device);
        }
    }

    /// BigSound's state: which output it asks "Parece um fone?" about,
    /// which plays Som original, what recorders hear, the filters of every
    /// microphone and each microphone's own, and the corrections of the
    /// output in use.
    pub fn sync(self: &Rc<Self>, state: &State) {
        let shown = |state: &State| {
            (
                state.asks_headphones,
                state.enabled,
                state.profile == ORIGINAL,
                state.device.clone(),
                state.microphones.clone(),
                state.chains.clone(),
                state.chains_error.clone(),
                state.shared.clone(),
                state.shared_error.clone(),
                state.canceller.clone(),
                (state.levels.clone(), state.levels_error.clone()),
                (
                    state.headphone.clone(),
                    state.hearing.clone(),
                    state.multi_output.clone(),
                ),
            )
        };
        if shown(&self.state.borrow()) == shown(state) {
            return;
        }
        self.state.replace(state.clone());
        if let Some(every_microphone) = &self.every_microphone {
            every_microphone.show(state);
        }
        if let Some(audio) = self.audio.upgrade() {
            self.show(audio.graph().as_ref());
        }
    }

    /// A check box of Saída toggled: play on every output checked, on the
    /// output in use alone below two; an output in use unchecked hands its
    /// place to the first checked.
    fn together_toggled(&self, widget: &gtk::CheckButton) {
        let devices = self.devices.borrow();
        let checked: Vec<&Rc<Device>> = devices.iter().filter(|device| device.checked()).collect();
        let in_use = devices.iter().find(|device| device.in_use());
        if let (Some(in_use), Some(first)) = (in_use, checked.first()) {
            if !in_use.checked() {
                send(
                    &self.audio,
                    AudioCommand::SetDefaultSink {
                        node: first.node.get(),
                    },
                );
            }
        }
        let names = if checked.len() >= 2 {
            checked.iter().map(|device| device.node_name()).collect()
        } else {
            Vec::new()
        };
        crate::client::send(
            &self.client,
            widget,
            crate::client::Command::PlayTogether(names),
        );
    }

    /// The nodes worth metering while this page shows: outputs something
    /// plays into, and inputs something records from. A tap anywhere else
    /// would keep a device awake, or open a microphone, to draw silence.
    pub fn metered(&self, graph: &Graph) -> Vec<(GlobalId, bool)> {
        let output = self.kind == NodeKind::Sink;
        let mut nodes: Vec<(GlobalId, bool)> = self
            .devices
            .borrow()
            .iter()
            .map(|device| device.node.get())
            .filter(|node| {
                if output {
                    graph.is_in_use(*node)
                } else {
                    recorded(graph, *node)
                }
            })
            .map(|node| (node, output))
            .collect();
        if let Some((expander, monitors)) = &self.monitors {
            if expander.is_expanded() {
                for monitor in monitors.borrow().iter() {
                    let node = monitor.node.get();
                    if graph.is_in_use(node) && !nodes.contains(&(node, true)) {
                        nodes.push((node, true));
                    }
                }
            }
        }
        nodes
    }

    /// A reading of the sound arriving at `node`, and its "Alto demais"
    /// mark when the device takes one.
    pub fn level(&self, node: GlobalId, peak: f32) {
        for device in self.devices.borrow().iter() {
            if device.node.get() == node {
                device.strip.level(peak);
                if device.clips() {
                    device.show_clip(self.marks.borrow_mut().observe(node, peak));
                }
            }
        }
        if let Some((_, monitors)) = &self.monitors {
            for monitor in monitors.borrow().iter() {
                if monitor.node.get() == node {
                    monitor.strip.level(peak);
                }
            }
        }
    }

    /// Clear the "Alto demais" mark of `node`, as the person clicking it
    /// does.
    pub(super) fn reset_clip(&self, node: GlobalId) {
        self.marks.borrow_mut().reset(node);
    }

    /// Clear the levels of the strips not in `metered`.
    pub fn silence_except(&self, metered: &[(GlobalId, bool)]) {
        let is_metered = |node: GlobalId| metered.iter().any(|(each, _)| *each == node);
        for device in self.devices.borrow().iter() {
            if !is_metered(device.node.get()) {
                device.strip.silence();
            }
        }
        if let Some((_, monitors)) = &self.monitors {
            for monitor in monitors.borrow().iter() {
                if !is_metered(monitor.node.get()) {
                    monitor.strip.silence();
                }
            }
        }
    }

    /// Show the tools' words, or only their icons in a narrow window.
    pub fn set_words(&self, shown: bool) {
        self.words.set(shown);
        for device in self.devices.borrow().iter() {
            device.strip.set_words(shown);
        }
        if let Some((_, monitors)) = &self.monitors {
            for monitor in monitors.borrow().iter() {
                monitor.strip.set_words(shown);
            }
        }
    }

    /// Open the further settings of the output on `card`, with its channels
    /// when it has more than two, and put the focus on ⌄.
    pub fn open(&self, card: GlobalId, graph: &Graph) {
        for device in self.devices.borrow().iter() {
            let Some(node) = graph.node(device.node.get()) else {
                continue;
            };
            if node.device_id != Some(card) {
                continue;
            }
            device.more.set_active(true);
            if graph
                .volume_of(node.id)
                .is_some_and(|volume| volume.channels.len() > 2)
            {
                device.strip.split.set_active(true);
            }
            device.more.grab_focus();
            return;
        }
    }

    /// Put the focus where an action that opened the page leads: `focus` is
    /// one of the `silence::FOCUS_*` places. The volume of the device in
    /// use; another device than the one in use, to try it; or the first
    /// card to check, with its fix. A place the page does not show leaves
    /// the focus on the device in use.
    pub fn focus(&self, focus: &str) {
        if focus == silence::FOCUS_CARDS && self.notices.focus_fix() {
            return;
        }
        let devices = self.devices.borrow();
        let in_use = devices.iter().find(|device| device.in_use());
        if focus == silence::FOCUS_VOLUME {
            if let Some(device) = in_use {
                device.strip.focus_volume();
                return;
            }
        }
        let other = devices.iter().find(|device| !device.in_use());
        let chosen = if focus == silence::FOCUS_DEVICES {
            other.or(in_use)
        } else {
            in_use.or(other)
        };
        if let Some(device) = chosen {
            device.focus();
        }
    }

    /// The device in use as the sidebar says it: "Notebook · 72%".
    pub fn summary(&self, graph: &Graph) -> String {
        let node = if self.kind == NodeKind::Sink {
            graph.default_sink()
        } else {
            graph.default_source()
        };
        let Some(node) = node else {
            return if self.kind == NodeKind::Sink {
                tr("No output")
            } else {
                tr("No input")
            };
        };
        let short = naming(graph, node).short;
        match graph.volume_of(node.id) {
            Some(volume) if volume.muted => tr("{device} · muted").replace("{device}", &short),
            Some(volume) => format!("{short} · {}", mixer::percent_text(volume.percent())),
            None => short,
        }
    }
}
