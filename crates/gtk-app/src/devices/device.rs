//! One output or input in Saída or Entrada: its strip, the radio that puts
//! it in use, and what ⌄ opens (the volume of each channel, the socket, on
//! an input its volume for the person's voice and its filters, on the
//! output in use its headphone and hearing corrections, the extra delay
//! and, on HDMI,
//! the formats the receiver decodes).
use super::chain::Chain;
use super::headphone_correction::HeadphoneCorrection;
use super::hearing_test::HearingTest;
use super::leveling::{follows, Leveling};
use super::listen_back::ListenBack;
use super::Devices;
use crate::audio::Audio;
use crate::choices::{choices_factory, replace_strings, Choice};
use crate::client::{Command, HEADPHONE};
use crate::controls::{self, number_label, typed_number, Unit};
use crate::hearing::{tone_on, Hearing};
use crate::mixer::{self, Strip, Write};
use crate::naming::{naming, show_icon, Naming};
use crate::targets::ORIGINAL;
use crate::tr;
use bigsound_audio::{
    AudioCommand, AudioFormat, GlobalId, Graph, Iec958Codec, Node, NodeKind, PortDirection, Route,
    Volume,
};
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The sockets of the card that `node` can use in its profile, with the
/// index of the one it uses.
fn sockets<'a>(graph: &'a Graph, node: &Node) -> (Vec<&'a Route>, Option<i32>) {
    let (Some(card), Some(device)) = (node.device_id, node.card_profile_device) else {
        return (Vec::new(), None);
    };
    let direction = if node.kind == NodeKind::Sink {
        PortDirection::Output
    } else {
        PortDirection::Input
    };
    let active = graph.active_profile(card);
    let mut found: Vec<&Route> = graph
        .offered_routes(card)
        .filter(|route| {
            route.direction == direction
                && (route.devices.is_empty() || route.devices.contains(&device))
                && (route.profiles.is_empty()
                    || active.is_some_and(|active| route.profiles.contains(&active)))
        })
        .collect();
    found.sort_by_key(|route| (std::cmp::Reverse(route.priority), route.index));
    (found, graph.route_of(node.id).map(|route| route.index))
}

pub(super) fn send(audio: &Weak<Audio>, command: AudioCommand) {
    if let Some(audio) = audio.upgrade() {
        audio.send(command);
    }
}

/// The format a device runs at, as ⌄ shows it: "2 canais, 48 kHz, S32LE",
/// the rate left out when the node leaves it to the graph. A device
/// suspended while nothing uses it has no format: "nenhum, nada tocando".
fn format_text(format: Option<&AudioFormat>) -> String {
    let Some(format) = format else {
        return tr("none, nothing playing");
    };
    let mut parts =
        vec![
            gettextrs::ngettext("{count} channel", "{count} channels", format.channels)
                .replace("{count}", &format.channels.to_string()),
        ];
    if let Some(rate) = format.rate {
        // 48 kHz, 44,1 kHz, 22,05 kHz: the digits the rate has, no more.
        let kilohertz = format!("{:.3}", f64::from(rate) / 1000.0);
        let kilohertz = kilohertz.trim_end_matches('0').trim_end_matches('.');
        parts.push(format!(
            "{} kHz",
            kilohertz.replace('.', &gettextrs::pgettext("decimal separator", "."))
        ));
    }
    parts.push(format.sample_format.clone());
    parts.join(", ")
}

/// A row of a device's further settings.
fn detail_row(title: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .activatable(false)
        .build()
}

const FORMATS: [(Iec958Codec, &str); 8] = [
    (Iec958Codec::Pcm, "PCM"),
    (Iec958Codec::Ac3, "AC-3"),
    (Iec958Codec::Eac3, "E-AC-3"),
    (Iec958Codec::Dts, "DTS"),
    (Iec958Codec::DtsHd, "DTS-HD"),
    (Iec958Codec::TrueHd, "TrueHD"),
    (Iec958Codec::Mpeg, "MPEG"),
    (Iec958Codec::Aac, "AAC"),
];

/// One output or input: its strip and what ⌄ opens.
pub(super) struct Device {
    pub(super) strip: Rc<Strip>,
    radio: gtk::CheckButton,
    /// In place of the radio while the sound plays on several outputs: this
    /// one plays too.
    together: gtk::CheckButton,
    tile: gtk::Image,
    pub(super) more: gtk::ToggleButton,
    more_icon: gtk::Image,
    pub(super) node: Rc<Cell<GlobalId>>,
    /// The node's name, which BigSound's question names.
    node_name: RefCell<String>,
    /// The card and the socket in use, for the writes of ⌄.
    socket: Cell<Option<(GlobalId, i32)>>,
    port: adw::ComboRow,
    ports: gtk::StringList,
    /// Each listed socket's route index.
    port_routes: RefCell<Vec<i32>>,
    /// Whether something is plugged into each listed socket.
    port_plugged: Rc<RefCell<Vec<Choice>>>,
    delay_row: adw::ActionRow,
    delay: gtk::Adjustment,
    delay_value: gtk::EditableLabel,
    shorter: gtk::Button,
    longer: gtk::Button,
    formats_row: gtk::ListBoxRow,
    formats: Vec<(Iec958Codec, gtk::CheckButton)>,
    formats_group: gtk::Box,
    /// The format the device runs at, read only.
    sound_format: gtk::Label,
    /// "Parece um fone?", on outputs.
    prompt: Option<(gtk::Label, gtk::Button, gtk::Button)>,
    /// "Testar o som", on outputs, shown on the one in use.
    hearing: Option<Rc<Hearing>>,
    /// The volume of an input for the person's voice.
    leveling: Option<Rc<Leveling>>,
    /// Ouvir o microfone, on an input.
    listen_back: Option<Rc<ListenBack>>,
    /// The filters of an input.
    chain: Option<Rc<Chain>>,
    /// "Corrigir meu fone", on outputs, shown on the one in use.
    correction: Option<Rc<HeadphoneCorrection>>,
    /// "Ajustar à minha audição", on outputs, shown on the one in use.
    hearing_test: Option<Rc<HearingTest>>,
    /// "Alto demais", latched while the page's mark of this device is set.
    clip: gtk::Button,
    /// Whether the device takes the mark: an input, or the output in use
    /// playing Som original. After BigSound's limiter nothing reaches full
    /// scale, so a processed output never would.
    clips: Cell<bool>,
    updating: Cell<bool>,
}

/// The strip of the node `node` holds, which writes through `audio`; an
/// output's channels play a test tone.
fn device_strip(audio: &Weak<Audio>, node: &Rc<Cell<GlobalId>>, output: bool) -> Rc<Strip> {
    let (audio, node) = (audio.clone(), node.clone());
    Strip::new(output, move |write| {
        let node = node.get();
        send(
            &audio,
            match write {
                Write::Volume(percent) => AudioCommand::SetVolume { node, percent },
                Write::Muted(muted) => AudioCommand::SetMuted { node, muted },
                Write::Channels(channels) => AudioCommand::SetChannels { node, channels },
                Write::Test(position) => AudioCommand::TestTone {
                    device: node,
                    position,
                },
            },
        );
    })
}

/// The start of the strip: the radio that puts the device in use, in the
/// group of `radios`, the check box that takes its place while the sound
/// plays on several outputs, and the device's icon.
fn lead(
    strip: &Strip,
    radios: &gtk::CheckButton,
) -> (gtk::CheckButton, gtk::CheckButton, gtk::Image) {
    let radio = gtk::CheckButton::builder()
        .valign(gtk::Align::Center)
        .build();
    radio.set_group(Some(radios));
    let together = gtk::CheckButton::builder()
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    let tile = gtk::Image::builder()
        .pixel_size(20)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    strip.lead.append(&radio);
    strip.lead.append(&together);
    strip.lead.append(&tile);
    // The icon and the name do what the radio or the check box shown does.
    click_selects(
        &radio,
        &together,
        [tile.upcast_ref(), strip.name_label().upcast_ref()],
    );
    (radio, together, tile)
}

/// A click on one of `targets` puts the device in use, as `radio` does, or
/// toggles `together` while it shows in place of the radio.
fn click_selects(
    radio: &gtk::CheckButton,
    together: &gtk::CheckButton,
    targets: [&gtk::Widget; 2],
) {
    for target in targets {
        let click = gtk::GestureClick::new();
        let (radio, together) = (radio.downgrade(), together.downgrade());
        click.connect_released(move |_, _, _, _| {
            let (Some(radio), Some(together)) = (radio.upgrade(), together.upgrade()) else {
                return;
            };
            if together.is_visible() {
                together.set_active(!together.is_active());
                together.grab_focus();
            } else {
                radio.set_active(true);
                radio.grab_focus();
            }
        });
        target.add_controller(click);
    }
}

/// The extra delay of ⌄: its row, the value, the typed number and the
/// buttons that shorten and lengthen it.
struct Delay {
    row: adw::ActionRow,
    value: gtk::Adjustment,
    number: gtk::EditableLabel,
    shorter: gtk::Button,
    longer: gtk::Button,
}

fn delay_controls() -> Delay {
    let value = gtk::Adjustment::new(0.0, -500.0, 500.0, 10.0, 100.0, 0.0);
    let number = number_label();
    number.set_valign(gtk::Align::Center);
    let hint = gtk::Revealer::new();
    typed_number((-500.0, 500.0), 1.0, Unit::Ms, &number, &hint, &value);
    let step = |icon: &str, name: String| {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .tooltip_text(&name)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&name)]);
        button
    };
    let shorter = step("list-remove-symbolic", tr("Decrease the delay"));
    let longer = step("list-add-symbolic", tr("Increase the delay"));
    let spin = gtk::Box::builder().spacing(4).build();
    spin.append(&shorter);
    spin.append(&number);
    spin.append(&longer);
    let row = detail_row(&tr("Sync with the picture"));
    row.set_subtitle(&tr("Delays or advances the sound to match the picture"));
    hint.set_halign(gtk::Align::End);
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    column.append(&spin);
    column.append(&hint);
    row.add_suffix(&column);
    Delay {
        row,
        value,
        number,
        shorter,
        longer,
    }
}

/// ⌄, the tool that opens a device's further settings, at the end of the
/// strip's tools, and its icon, which turns when it opens.
fn more_tool(strip: &Strip) -> (gtk::ToggleButton, gtk::Image) {
    let (more, word) = mixer::tool("pan-down-symbolic", &tr("More settings"), true);
    let icon = more
        .child()
        .and_then(|content| content.last_child())
        .and_downcast::<gtk::Image>()
        .expect("a tool ends with its icon when the word comes first");
    strip.tools.append(&more);
    strip.add_word(&word);
    (more, icon)
}

/// Whether `node` is the output in use playing Som original, as the
/// `state` says: it does only of the device in use.
fn plays_original(node: &Node, in_use: bool, state: &State) -> bool {
    in_use && state.profile == ORIGINAL && state.device == node.name
}

/// Whether `node` takes the "Alto demais" mark: an input, or the output in
/// use playing Som original. A processed output never reaches full scale:
/// BigSound's limiter holds it under its ceiling.
fn takes_clip_mark(node: &Node, in_use: bool, state: &State) -> bool {
    node.kind == NodeKind::Source || plays_original(node, in_use, state)
}

/// "Alto demais", hidden until the sound reaches full scale, and its word.
fn clip_mark() -> (gtk::Button, gtk::Label) {
    let word = gtk::Label::new(Some(&tr("Too loud")));
    let content = gtk::Box::builder().spacing(4).build();
    content.append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
    content.append(&word);
    let button = gtk::Button::builder()
        .child(&content)
        .valign(gtk::Align::Center)
        .visible(false)
        .tooltip_text(tr("The sound is distorting; turn the volume down"))
        .css_classes(["flat", "tool", "clip-mark"])
        .build();
    (button, word)
}

/// The tools before ⌄ on the strip of a device of `page`: "Alto demais",
/// and on an output "Testar o som", shown on the one in use, with its
/// question and reply under the strip.
fn mark_and_test(strip: &Strip, page: &Devices) -> (gtk::Button, Option<Rc<Hearing>>) {
    let (clip, clip_word) = clip_mark();
    strip.tools.append(&clip);
    strip.add_word(&clip_word);
    let hearing = (page.kind == NodeKind::Sink).then(|| {
        let hearing = Hearing::new(&page.audio, &page.program_name);
        hearing.test.set_visible(false);
        strip.tools.append(&hearing.test);
        strip.add_word(&hearing.word);
        strip.after.append(&hearing.answer);
        hearing
    });
    (clip, hearing)
}

/// What the formats are, over their checks.
fn formats_titles() -> gtk::Box {
    let titles = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    titles.append(
        &gtk::Label::builder()
            .label(tr("Formats the receiver decodes"))
            .xalign(0.0)
            .build(),
    );
    titles.append(
        &gtk::Label::builder()
            .label(tr("They pass straight to the receiver, without conversion"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    titles
}

/// The formats of ⌄ on HDMI: the row, a check per format, PCM always on,
/// and the group of checks.
fn formats_row() -> (
    gtk::ListBoxRow,
    Vec<(Iec958Codec, gtk::CheckButton)>,
    gtk::Box,
) {
    let group = gtk::Box::builder()
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    let checks = adw::WrapBox::builder()
        .child_spacing(18)
        .line_spacing(6)
        .build();
    let mut formats = Vec::new();
    for (codec, label) in FORMATS {
        let check = gtk::CheckButton::with_label(label);
        if codec == Iec958Codec::Pcm {
            check.set_active(true);
            check.set_sensitive(false);
            check.set_tooltip_text(Some(&tr("PCM always passes")));
        }
        checks.append(&check);
        formats.push((codec, check));
    }
    group.append(&checks);
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["formats"])
        .build();
    column.append(&formats_titles());
    column.append(&group);
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .child(&column)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(&tr(
        "Formats the receiver decodes",
    ))]);
    (row, formats, group)
}

/// "Parece um fone?" under the strip of an output: the question, Optimize
/// for headphones and Dismiss.
fn headphone_prompt(strip: &Strip) -> (gtk::Label, gtk::Button, gtk::Button) {
    let ask = gtk::Label::new(Some(&tr("Looks like headphones?")));
    let line = gtk::Box::builder().spacing(6).hexpand(true).build();
    line.append(
        &gtk::Image::builder()
            .icon_name("audio-headphones-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    line.append(&ask);
    let optimize = gtk::Button::builder()
        .label(tr("Optimize for headphones"))
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action", "small"])
        .build();
    let dismiss = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular", "small"])
        .build();
    strip.below.append(&line);
    strip.below.append(&optimize);
    strip.below.append(&dismiss);
    (ask, optimize, dismiss)
}

/// The last row of ⌄, read only: the format the device runs at, and the
/// label that shows it.
fn sound_format_row() -> (adw::ActionRow, gtk::Label) {
    let value = gtk::Label::builder()
        .valign(gtk::Align::Center)
        .selectable(true)
        .css_classes(["dim-label", "numeric"])
        .build();
    let row = detail_row(&tr("Format in use"));
    row.add_suffix(&value);
    (row, value)
}

/// The socket of ⌄: its row, its list and what each socket offers.
fn port_row() -> (adw::ComboRow, gtk::StringList, Rc<RefCell<Vec<Choice>>>) {
    let ports = gtk::StringList::new(&[]);
    let plugged: Rc<RefCell<Vec<Choice>>> = Rc::default();
    let port = adw::ComboRow::builder()
        .title(tr("Connector"))
        .model(&ports)
        .build();
    port.set_list_factory(Some(&choices_factory(&plugged)));
    // The choice shown in the row is a list item too, named only by a factory.
    port.set_factory(Some(&choices_factory(&plugged)));
    (port, ports, plugged)
}

impl Device {
    pub(super) fn new(page: &Rc<Devices>) -> Rc<Self> {
        let output = page.kind == NodeKind::Sink;
        let node = Rc::new(Cell::new(0));
        let strip = device_strip(&page.audio, &node, output);
        if !output {
            strip.say_level();
        }
        let (radio, together, tile) = lead(&strip, &page.radios);
        let (clip, hearing) = mark_and_test(&strip, page);
        let (more, more_icon) = more_tool(&strip);
        strip.set_words(page.words.get());

        // ⌄: the channels, the socket, the extra delay, on HDMI the formats,
        // and the format the device runs at.
        let (port, ports, port_plugged) = port_row();
        let delay = delay_controls();
        let (formats_row, formats, formats_group) = formats_row();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["strip-details"])
            .build();
        list.append(&strip.channels_section());
        list.append(&port);
        let leveling = (!output).then(|| Leveling::new(&page.client));
        for row in leveling.iter().flat_map(|leveling| &leveling.rows) {
            list.append(row);
        }
        let listen_back = (!output).then(ListenBack::new);
        if let Some(listen_back) = &listen_back {
            list.append(&listen_back.row);
        }
        let chain = (!output).then(|| Chain::of_microphone(&page.client));
        for row in chain.iter().flat_map(|chain| &chain.rows) {
            list.append(row);
        }
        let correction = output.then(|| HeadphoneCorrection::new(&page.client));
        if let Some(correction) = &correction {
            list.append(&correction.row);
        }
        let hearing_test = output.then(|| HearingTest::new(&page.client, &page.audio));
        if let Some(hearing_test) = &hearing_test {
            list.append(&hearing_test.row);
        }
        list.append(&delay.row);
        list.append(&formats_row);
        let (format_row, sound_format) = sound_format_row();
        list.append(&format_row);
        strip.details.set_child(Some(&list));
        let prompt = output.then(|| headphone_prompt(&strip));

        let device = Rc::new(Device {
            strip,
            radio,
            together,
            tile,
            more,
            more_icon,
            node,
            node_name: RefCell::default(),
            socket: Cell::new(None),
            port,
            ports,
            port_routes: RefCell::default(),
            port_plugged,
            delay_row: delay.row,
            delay: delay.value,
            delay_value: delay.number,
            shorter: delay.shorter,
            longer: delay.longer,
            formats_row,
            formats,
            formats_group,
            sound_format,
            prompt,
            hearing,
            leveling,
            listen_back,
            chain,
            correction,
            hearing_test,
            clip,
            clips: Cell::new(false),
            updating: Cell::new(false),
        });
        device.connect(page);
        device
    }

    fn connect(self: &Rc<Self>, page: &Rc<Devices>) {
        let output = page.kind == NodeKind::Sink;
        let (weak, audio) = (Rc::downgrade(self), page.audio.clone());
        self.radio.connect_toggled(move |radio| {
            let Some(device) = weak.upgrade() else {
                return;
            };
            if device.updating.get() || !radio.is_active() {
                return;
            }
            let node = device.node.get();
            send(
                &audio,
                if output {
                    AudioCommand::SetDefaultSink { node }
                } else {
                    AudioCommand::SetDefaultSource { node }
                },
            );
        });
        let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
        self.together.connect_toggled(move |together| {
            let (Some(device), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else {
                return;
            };
            if !device.updating.get() {
                page.together_toggled(together);
            }
        });
        let weak = Rc::downgrade(self);
        self.more.connect_toggled(move |more| {
            if let Some(device) = weak.upgrade() {
                let open = more.is_active();
                device.strip.details.set_reveal_child(open);
                device.more_icon.set_icon_name(Some(if open {
                    "pan-up-symbolic"
                } else {
                    "pan-down-symbolic"
                }));
                more.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
            }
        });
        // A click clears "Alto demais" until the sound reaches full scale
        // again.
        let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
        self.clip.connect_clicked(move |_| {
            let (Some(device), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else {
                return;
            };
            page.reset_clip(device.node.get());
            device.show_clip(false);
            device.radio.grab_focus();
        });
        self.connect_details(&page.audio);
        self.connect_prompt(page);
        if let Some(chain) = &self.chain {
            chain.connect();
        }
    }

    /// What ⌄ writes: the socket, the extra delay and the formats.
    fn connect_details(self: &Rc<Self>, audio: &Weak<Audio>) {
        let (weak, audio_port) = (Rc::downgrade(self), audio.clone());
        self.port.connect_selected_notify(move |port| {
            let Some(device) = weak.upgrade() else {
                return;
            };
            if device.updating.get() {
                return;
            }
            let route = device
                .port_routes
                .borrow()
                .get(port.selected() as usize)
                .copied();
            if let (Some((card, _)), Some(route)) = (device.socket.get(), route) {
                // The jack of this device; which device plays is not changed.
                let choice = AudioCommand::ChooseOutput {
                    card,
                    route,
                    make_default: false,
                };
                send(&audio_port, choice);
            }
        });
        let (weak, audio_delay) = (Rc::downgrade(self), audio.clone());
        self.delay.connect_value_changed(move |delay| {
            let Some(device) = weak.upgrade() else {
                return;
            };
            device.delay_shown();
            if device.updating.get() {
                return;
            }
            if let Some((card, route)) = device.socket.get() {
                send(
                    &audio_delay,
                    AudioCommand::SetLatencyOffset {
                        card,
                        route,
                        nanos: (delay.value() * 1e6) as i64,
                    },
                );
            }
        });
        for (button, step) in [(&self.shorter, -10.0), (&self.longer, 10.0)] {
            let delay = self.delay.downgrade();
            button.connect_clicked(move |_| {
                if let Some(delay) = delay.upgrade() {
                    delay.set_value(delay.value() + step);
                }
            });
        }
        self.connect_formats(audio);
    }

    fn connect_formats(self: &Rc<Self>, audio: &Weak<Audio>) {
        for (_, check) in &self.formats {
            let (weak, audio) = (Rc::downgrade(self), audio.clone());
            check.connect_toggled(move |_| {
                let Some(device) = weak.upgrade() else {
                    return;
                };
                if device.updating.get() {
                    return;
                }
                let codecs = device
                    .formats
                    .iter()
                    .filter(|(_, check)| check.is_active())
                    .map(|(codec, _)| *codec)
                    .collect();
                if let Some((card, route)) = device.socket.get() {
                    send(
                        &audio,
                        AudioCommand::SetFormats {
                            card,
                            route,
                            codecs,
                        },
                    );
                }
            });
        }
    }

    /// Optimize for headphones and Dismiss answer BigSound's question.
    fn connect_prompt(self: &Rc<Self>, page: &Rc<Devices>) {
        let Some((_, optimize, dismiss)) = &self.prompt else {
            return;
        };
        let (weak, page_weak) = (Rc::downgrade(self), Rc::downgrade(page));
        optimize.connect_clicked(move |button| {
            let (Some(device), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else {
                return;
            };
            let name = device.node_name.borrow().clone();
            let shown = device.strip.name();
            let (client, radio) = (page.client.clone(), device.radio.clone());
            let widget = button.clone();
            radio.grab_focus();
            glib::spawn_future_local(async move {
                let Some(client) = client.upgrade() else {
                    return;
                };
                match client
                    .call(vec![Command::DeviceKind(name, HEADPHONE)])
                    .await
                {
                    Ok(()) => crate::announce(
                        &radio,
                        &tr("{device}: optimized for headphones").replace("{device}", &shown),
                    ),
                    Err(error) => crate::show_error(
                        &widget,
                        &tr("Could not optimize for headphones"),
                        &crate::cause(&error),
                    ),
                }
            });
        });
        let (weak, client) = (Rc::downgrade(self), page.client.clone());
        dismiss.connect_clicked(move |button| {
            if let Some(device) = weak.upgrade() {
                let name = device.node_name.borrow().clone();
                crate::client::send(&client, button, Command::DismissKindPrompt(name));
                device.radio.grab_focus();
            }
        });
    }

    fn delay_shown(&self) {
        let value = self.delay.value();
        let shown = controls::text(value, Unit::Ms);
        if !self.delay_value.is_editing() {
            self.delay_value.set_text(&shown);
        }
        self.delay_value
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Sync {device} with the picture, in milliseconds: {value}")
                    .replace("{device}", &self.strip.name())
                    .replace("{value}", &shown),
            )]);
        self.shorter.set_sensitive(value > -500.0);
        self.longer.set_sensitive(value < 500.0);
    }

    /// Put the focus on the radio that puts this device in use.
    pub(super) fn focus(&self) {
        if self.together.is_visible() {
            self.together.grab_focus();
        } else {
            self.radio.grab_focus();
        }
    }

    /// Whether this is the device in use, as its radio shows.
    pub(super) fn in_use(&self) -> bool {
        self.radio.is_active()
    }

    /// Show the check box in place of the radio while `choosing`, checked
    /// when the sound plays here; `name` names the device.
    pub(super) fn show_together(&self, choosing: bool, checked: bool, name: &str) {
        self.updating.set(true);
        self.radio.set_visible(!choosing);
        self.together.set_visible(choosing);
        if self.together.is_active() != checked {
            self.together.set_active(checked);
        }
        self.together
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Play on {device} too").replace("{device}", name),
            )]);
        self.updating.set(false);
    }

    /// Whether the sound plays here among several, as its check box shows.
    pub(super) fn checked(&self) -> bool {
        self.together.is_active()
    }

    /// The node's name.
    pub(super) fn node_name(&self) -> String {
        self.node_name.borrow().clone()
    }

    /// Whether the device takes the "Alto demais" mark.
    pub(super) fn clips(&self) -> bool {
        self.clips.get()
    }

    /// Show "Alto demais" while the page's mark is set.
    pub(super) fn show_clip(&self, marked: bool) {
        self.clip.set_visible(marked);
    }

    /// Show `node` as `graph` has it; `in_use` marks the default device,
    /// which BigSound's `state` describes.
    pub(super) fn show(&self, graph: &Graph, node: &Node, in_use: bool, state: &State) {
        let asks = state.asks_headphones && state.device == node.name;
        self.updating.set(true);
        self.node.set(node.id);
        node.name.clone_into(&mut self.node_name.borrow_mut());
        let naming = naming(graph, node);
        self.strip
            .titles(&naming.name, &naming.detail, &naming.name);
        show_icon(&self.tile, naming.icons);
        self.radio
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Use {device}").replace("{device}", &naming.name),
            )]);
        if self.radio.is_active() != in_use {
            self.radio.set_active(in_use);
        }
        self.strip.tag.set_visible(in_use);
        // The state says which profile only of the device in use.
        let original = plays_original(node, in_use, state);
        self.strip.tag.set_text(&if original {
            tr("In use · Original sound")
        } else {
            tr("In use")
        });
        self.strip.show(graph.volume_of(node.id));
        self.strip.tone(tone_on(graph, node));
        self.clips.set(takes_clip_mark(node, in_use, state));
        let mark = tr("Too loud on {device}").replace("{device}", &naming.name);
        self.clip
            .update_property(&[gtk::accessible::Property::Label(&mark)]);
        if let Some(hearing) = &self.hearing {
            hearing.test.set_visible(in_use);
            hearing
                .test
                .update_property(&[gtk::accessible::Property::Label(
                    &tr("Test the sound on {device}").replace("{device}", &naming.name),
                )]);
            hearing.show(graph, in_use.then_some(node));
        }
        let has = self.show_details(graph, node, &naming.name);
        if let Some(leveling) = &self.leveling {
            let volume = graph.volume_of(node.id);
            let reading = (
                volume.map_or(100.0, Volume::percent),
                volume.is_some_and(|volume| volume.muted),
            );
            leveling.show(&node.name, &naming.name, reading, in_use, state);
            let range = state.levels.get(&node.name).and_then(|kept| kept.range);
            let said = range.map(|(low, high)| {
                let shown = tr("Automatic, {low}–{high}%")
                    .replace("{low}", &low.to_string())
                    .replace("{high}", &high.to_string());
                (shown, follows((low, high), in_use))
            });
            self.strip.automatic(
                said.as_ref()
                    .map(|(shown, about)| (shown.as_str(), about.as_str())),
            );
        }
        if let Some(listen_back) = &self.listen_back {
            listen_back.show(&node.name, &naming.name);
        }
        if let Some(chain) = &self.chain {
            chain.show(&node.name, &naming.name, state);
        }
        if let Some(correction) = &self.correction {
            correction.show(in_use, &naming.name, state);
        }
        if let Some(hearing_test) = &self.hearing_test {
            hearing_test.show(graph, node, in_use, &naming.name, state);
        }
        self.show_format(node, &naming.name);
        self.show_more(has, &naming.name);
        self.show_prompt(asks, &naming);
        self.updating.set(false);
    }

    /// ⌄: what this device has of it. Whether it has a choice of sockets,
    /// a delay and formats.
    fn show_details(&self, graph: &Graph, node: &Node, name: &str) -> (bool, bool, bool) {
        let (routes, active) = sockets(graph, node);
        let socket = node.device_id.zip(active);
        self.socket.set(socket);
        let texts: Vec<String> = routes
            .iter()
            .map(|route| {
                if route.available.worth_offering() {
                    route.description.clone()
                } else {
                    tr("{connector} (nothing plugged in)")
                        .replace("{connector}", &route.description)
                }
            })
            .collect();
        let listed: Vec<i32> = routes.iter().map(|route| route.index).collect();
        self.port_plugged.replace(
            routes
                .iter()
                .map(|route| Choice {
                    available: route.available.worth_offering(),
                    detail: String::new(),
                })
                .collect(),
        );
        replace_strings(&self.ports, &texts);
        if let Some(position) = listed.iter().position(|route| Some(*route) == active) {
            self.port.set_selected(position as u32);
        }
        self.port_routes.replace(listed);
        self.port.set_visible(routes.len() > 1);
        let route = socket.and_then(|(card, index)| graph.active_route(card, index));
        self.delay_row.set_visible(route.is_some());
        if let Some(route) = route {
            let ms = (route.latency_offset_ns as f64 / 1e6).round();
            if (self.delay.value() - ms).abs() >= 0.5 {
                self.delay.set_value(ms);
            }
        }
        self.delay_shown();
        let codecs = route.and_then(|route| route.codecs.as_ref());
        self.formats_row.set_visible(codecs.is_some());
        if let Some(codecs) = codecs {
            for (codec, check) in &self.formats {
                check.set_active(*codec == Iec958Codec::Pcm || codecs.contains(codec));
            }
        }
        self.formats_group
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Formats {device} decodes").replace("{device}", name),
            )]);
        (routes.len() > 1, route.is_some(), codecs.is_some())
    }

    /// The format `node`, named `name`, runs at, in ⌄.
    fn show_format(&self, node: &Node, name: &str) {
        let format = format_text(node.format.as_ref());
        self.sound_format.set_text(&format);
        self.sound_format
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Format in use on {device}: {format}")
                    .replace("{device}", name)
                    .replace("{format}", &format),
            )]);
    }

    /// ⌄ itself, named after the settings it opens: the sockets, the delay
    /// and the formats `has` says the device has. Every device has its
    /// sound format there.
    fn show_more(&self, has: (bool, bool, bool), name: &str) {
        // The formats come with a route, and so with the delay.
        let what = match has {
            (true, false, _) => tr("More settings: connector"),
            (false, true, false) => tr("More settings: delay"),
            (true, true, false) => tr("More settings: connector and delay"),
            (false, true, true) => tr("More settings: delay and formats"),
            (true, true, true) => tr("More settings: connector, delay and formats"),
            (false, false, _) => tr("More settings: format in use"),
        };
        self.more.set_tooltip_text(Some(&what));
        self.more
            .update_property(&[gtk::accessible::Property::Label(
                &tr("More settings of {device}").replace("{device}", name),
            )]);
    }

    /// "Parece um fone?" while BigSound `asks` it about this output.
    fn show_prompt(&self, asks: bool, naming: &Naming) {
        let Some((ask, optimize, dismiss)) = &self.prompt else {
            return;
        };
        self.strip.below.set_visible(asks);
        ask.set_tooltip_text(Some(
            &tr("{device} was recognized as a Bluetooth speaker.")
                .replace("{device}", &naming.detail),
        ));
        optimize.update_property(&[gtk::accessible::Property::Label(
            &tr("Optimize {device} for headphones").replace("{device}", &naming.name),
        )]);
        let dismissed = tr("Dismiss: {device} is not headphones").replace("{device}", &naming.name);
        dismiss.set_tooltip_text(Some(&dismissed));
        dismiss.update_property(&[gtk::accessible::Property::Label(&dismissed)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The format as ⌄ reads it, in the source language: the tests load no
    /// catalog. Oracle: the rates in kHz worked out by hand.
    #[test]
    fn format_reads_as_written() {
        let format = |channels, rate, sample: &str| AudioFormat {
            sample_format: sample.to_owned(),
            channels,
            rate,
        };
        let cases = [
            (
                format(2, Some(48_000), "S32LE"),
                "2 channels, 48 kHz, S32LE",
            ),
            (
                format(1, Some(44_100), "S16LE"),
                "1 channel, 44.1 kHz, S16LE",
            ),
            (
                format(2, Some(22_050), "S16LE"),
                "2 channels, 22.05 kHz, S16LE",
            ),
            (format(6, None, "F32P"), "6 channels, F32P"),
        ];
        for (format, expected) in cases {
            assert_eq!(format_text(Some(&format)), expected);
        }
        assert_eq!(format_text(None), "none, nothing playing");
    }

    /// Which strips take "Alto demais". Oracle: plan v2, inputs and Som
    /// original outputs only, the state's profile being that of the device
    /// in use.
    #[test]
    fn clip_mark_on_inputs_and_original() {
        let device = |kind, name: &str| Node {
            kind,
            name: name.into(),
            ..Node::default()
        };
        let speakers = device(NodeKind::Sink, "alsa_output.speakers");
        let tv = device(NodeKind::Sink, "alsa_output.tv");
        let microphone = device(NodeKind::Source, "alsa_input.microphone");
        let state = |profile: &str| State {
            profile: profile.into(),
            device: "alsa_output.speakers".into(),
            ..State::default()
        };
        let cases = [
            (&microphone, false, "BigSound", true),
            (&speakers, true, "BigSound", false),
            (&speakers, true, ORIGINAL, true),
            (&speakers, false, ORIGINAL, false),
            (&tv, true, ORIGINAL, false),
        ];
        for (node, in_use, profile, marked) in cases {
            assert_eq!(
                takes_clip_mark(node, in_use, &state(profile)),
                marked,
                "{} in use {in_use} with {profile}",
                node.name
            );
        }
    }
}
