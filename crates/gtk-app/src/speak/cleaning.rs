//! Falar's card that cleans the voice, one switch each: "Tirar ruído de
//! fundo" with Leve or Alta qualidade, the "?" that tells them apart in
//! plain words first, and the filter's intensity; "Só a minha voz" with
//! Gravar de novo and Excluir minha voz while it plays; "Remover eco" with
//! what echo removal does now.
//!
//! Só a minha voz is the noise filter playing VoxLock, so the two filter
//! switches are never on together: turning one on plays its model in the
//! other's place.
use super::voice_print::{self, Choice, Standing};
use super::{MicrophoneChain, Writer, canceller_note, echo_off, switch_word};
use crate::controls::{Slider, Spec, Unit, titled_slider};
use crate::home::{advice, feature_line, text};
use crate::programs::experimental;
use crate::tr;
use bigsound_audio::GlobalId;
use bigsound_core::metadata::{FALLBACK_PLUGIN_MISSING, FALLBACK_VOICE_MISSING};
use bigsound_core::microphone_chains::{ECHO, INTENSITY, MODEL, SWITCH, VOXLOCK, VoicePrint};
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Echo removal's mode when it is off, and the one turning it on chooses.
const ECHO_OFF: &str = "off";
const ECHO_AUTOMATIC: &str = "auto";

pub(super) struct Cleaning {
    pub(super) root: gtk::Box,
    noise: gtk::Switch,
    noise_note: gtk::Label,
    /// Leve or Alta qualidade; while Só a minha voz plays it keeps the one
    /// the noise filter goes back to.
    quality: adw::ToggleGroup,
    voice: gtk::Switch,
    /// Why Só a minha voz cannot be chosen, while it cannot.
    voice_off: gtk::Box,
    voice_off_text: gtk::Label,
    /// Gravar de novo and Excluir minha voz, while Só a minha voz plays.
    voice_on: gtk::Box,
    /// While the microphone plays Leve in place of Só a minha voz: why,
    /// with Gravar sua voz when a voice is what it lacks.
    fallback: gtk::Box,
    fallback_text: gtk::Label,
    record: gtk::Button,
    intensity: Rc<Slider>,
    echo: gtk::Switch,
    echo_note: gtk::Label,
    /// Said while the microphone in use has filters of its own.
    scope: gtk::Label,
    writer: Rc<Writer>,
    /// Whether Só a minha voz can be chosen here, once asked.
    standing: RefCell<Option<Standing>>,
    asking: Cell<bool>,
    /// The microphone in use: its node and `node.name`.
    pub(super) microphone: RefCell<Option<(GlobalId, String)>>,
}

/// A line of the "?": `name` in bold, then what it is.
fn said(classes: &[&str], name: &str, about: &str) -> gtk::Label {
    let label = text(classes);
    label.set_max_width_chars(44);
    label.set_markup(&format!(
        "<b>{}</b>: {}",
        glib::markup_escape_text(name),
        glib::markup_escape_text(about),
    ));
    label
}

/// The "?" beside the noise choice, and what it opens.
fn help_button() -> gtk::MenuButton {
    let heading = text(&["heading"]);
    heading.set_text(&tr("Which to choose?"));
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    column.append(&heading);
    column.append(&said(&[], &tr("Light"), &tr("fast, removes common noise.")));
    column.append(&said(
        &[],
        &tr("High quality"),
        &tr("removes more, uses more of the computer."),
    ));
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    column.append(&said(
        &["dim-label", "caption"],
        &tr("Technical details"),
        &tr("Light uses DeepFilterNet3 (about 40 ms of delay). High quality uses DPDFNet-2 at 48 kHz (about 60 ms; some 5 times the processing)."),
    ));
    let name = tr("What Light and High quality are");
    let button = gtk::MenuButton::builder()
        .child(&gtk::Label::new(Some("?")))
        .popover(&gtk::Popover::builder().child(&column).build())
        .valign(gtk::Align::Center)
        .tooltip_text(&name)
        .css_classes(["circular"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    button
}

/// Intensidade, its value at the right, over its slider.
fn intensity(writer: &Weak<Writer>) -> (gtk::Box, Rc<Slider>) {
    let mut spec = Spec::new(INTENSITY, "", "", 0.0, 100.0, 1.0, 1.0, Unit::Percent);
    spec.title = tr("Noise filter intensity");
    let writer = writer.clone();
    let slider = Slider::new(spec, gtk::Orientation::Horizontal, false, move |slider| {
        if let Some(writer) = writer.upgrade() {
            writer.drag(INTENSITY, slider.scale.value().round().to_string());
        }
    });
    (titled_slider(&tr("Intensity"), &slider), slider)
}

/// The line that says why Só a minha voz cannot be chosen, hidden.
fn voice_off() -> (gtk::Box, gtk::Label) {
    let line = gtk::Box::builder()
        .spacing(8)
        .visible(false)
        .css_classes(["voice-print-off"])
        .build();
    line.append(
        &gtk::Image::builder()
            .icon_name("dialog-information-symbolic")
            .valign(gtk::Align::Start)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let said = text(&["caption"]);
    said.set_hexpand(true);
    line.append(&said);
    (line, said)
}

/// Why the microphone plays Leve in place of Só a minha voz, with Gravar a
/// sua voz, hidden.
fn fallback() -> (gtk::Box, gtk::Label, gtk::Button) {
    let (line, said) = advice();
    line.add_css_class("caution");
    said.set_hexpand(true);
    said.set_selectable(true);
    let record = gtk::Button::builder()
        .label(tr("Record your voice"))
        .valign(gtk::Align::Center)
        .build();
    line.append(&record);
    (line, said, record)
}

/// Why a microphone on Só a minha voz plays Leve, as the engine's
/// `fallback` word names it.
fn fallback_note(word: &str) -> String {
    match word {
        FALLBACK_VOICE_MISSING => {
            tr("The microphone is using Light: no voice is recorded for Only my voice.")
        }
        FALLBACK_PLUGIN_MISSING => tr(
            "The microphone is using Light: Only my voice is not installed (the voxlock-native package).",
        ),
        other => tr("The microphone is using Light: {reason}").replace("{reason}", other),
    }
}

/// A card's line of a filter: its tile, its title over its note, and its
/// switch, as [`feature_line`] makes it.
fn tiled_line(icon: &str, feature: &str, note: &str) -> (gtk::Box, gtk::Switch, gtk::Label) {
    let (line, switch, note) = feature_line(feature, note);
    line.prepend(&tile(icon));
    (line, switch, note)
}

/// The tile of a filter's line.
fn tile(icon: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(20)
        .valign(gtk::Align::Start)
        .css_classes(["icon-tile", "accent-tile", "small"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// Só a minha voz's line: its tile, its title with the experimental tag
/// over what it does, and its switch.
fn voice_line() -> (gtk::Box, gtk::Switch) {
    let feature = tr("Only my voice");
    let note = tr("Keeps only your voice: other voices near you and the TV are removed.");
    let switch = gtk::Switch::builder().valign(gtk::Align::Start).build();
    switch.update_property(&[
        gtk::accessible::Property::Label(&feature),
        gtk::accessible::Property::Description(&note),
    ]);
    let title = text(&["heading"]);
    title.set_text(&feature);
    let note_label = text(&["dim-label", "caption"]);
    note_label.set_text(&note);
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    words.append(&experimental(&title));
    words.append(&note_label);
    let line = gtk::Box::builder().spacing(12).build();
    line.append(&tile("avatar-default-symbolic"));
    line.append(&words);
    line.append(&switch);
    (line, switch)
}

/// Gravar de novo and Excluir minha voz, hidden.
fn voice_on() -> (gtk::Box, gtk::Button, gtk::Button) {
    let button = |label: &str, icon: &str, name: &str, classes: &[&str]| {
        // Not an AdwButtonContent: it names the button after its label over
        // the name set here.
        let content = gtk::Box::builder().spacing(6).build();
        content.append(
            &gtk::Image::builder()
                .icon_name(icon)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        content.append(&gtk::Label::new(Some(label)));
        let button = gtk::Button::builder()
            .child(&content)
            .css_classes(classes)
            .build();
        voice_print::named(&button, name);
        button
    };
    let record_again = button(
        &tr("Record again"),
        "media-record-symbolic",
        &tr("Record your voice again"),
        &[],
    );
    let delete = button(
        &tr("Delete my voice"),
        "user-trash-symbolic",
        &tr("Delete the recording of your voice"),
        &["flat", "destructive-action"],
    );
    let actions = gtk::Box::builder().spacing(12).visible(false).build();
    actions.append(&record_again);
    actions.append(&delete);
    (actions, record_again, delete)
}

impl Cleaning {
    pub(super) fn new(writer: &Rc<Writer>) -> Rc<Self> {
        let (noise_line, noise, noise_note) = tiled_line(
            "microphone-sensitivity-high-symbolic",
            &tr("Remove background noise"),
            &tr("Removes fan, keyboard and other noises."),
        );
        let quality = crate::programs::quality_group(&tr("Noise filter quality"));
        // The "?" moves under the choice where the window is too narrow for both.
        let choice = adw::WrapBox::builder()
            .child_spacing(10)
            .line_spacing(8)
            .build();
        choice.append(&quality);
        choice.append(&help_button());
        let (intensity_line, intensity) = intensity(&Rc::downgrade(writer));
        let (voice_line, voice) = voice_line();
        let (voice_off, voice_off_text) = voice_off();
        let (voice_on, record_again, delete) = voice_on();
        let (fallback, fallback_text, record) = fallback();
        let (echo_line, echo, echo_note) =
            tiled_line("call-start-symbolic", &tr("Remove echo"), "");
        let scope = text(&["dim-label", "caption"]);
        scope.set_visible(false);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .accessible_role(gtk::AccessibleRole::Group)
            .css_classes(["card", "listen-block"])
            .build();
        root.update_property(&[gtk::accessible::Property::Label(&tr("Voice cleaning"))]);
        for part in [
            noise_line.upcast_ref::<gtk::Widget>(),
            choice.upcast_ref(),
            intensity_line.upcast_ref(),
            gtk::Separator::new(gtk::Orientation::Horizontal).upcast_ref(),
            voice_line.upcast_ref(),
            voice_off.upcast_ref(),
            voice_on.upcast_ref(),
            fallback.upcast_ref(),
            gtk::Separator::new(gtk::Orientation::Horizontal).upcast_ref(),
            echo_line.upcast_ref(),
            scope.upcast_ref(),
        ] {
            root.append(part);
        }
        let cleaning = Rc::new(Cleaning {
            root,
            noise,
            noise_note,
            quality,
            voice,
            voice_off,
            voice_off_text,
            voice_on,
            fallback,
            fallback_text,
            record,
            intensity,
            echo,
            echo_note,
            scope,
            writer: writer.clone(),
            standing: RefCell::default(),
            asking: Cell::new(false),
            microphone: RefCell::default(),
        });
        cleaning.show_standing();
        cleaning.connect();
        cleaning.connect_voice(&record_again, &delete);
        cleaning
    }

    /// What Gravar de novo `again`, Gravar sua voz and Excluir minha voz
    /// `delete` do.
    fn connect_voice(self: &Rc<Self>, again: &gtk::Button, delete: &gtk::Button) {
        let weak = Rc::downgrade(self);
        delete.connect_clicked(move |button| {
            let weak = weak.clone();
            voice_print::delete(button, move || {
                if let Some(cleaning) = weak.upgrade() {
                    crate::client::refresh(&cleaning.writer.client);
                    cleaning.check();
                    cleaning.voice.grab_focus();
                }
            });
        });
        for button in [again, &self.record] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                if let Some(choice) = weak.upgrade().and_then(|cleaning| cleaning.choice()) {
                    voice_print::record(button, choice);
                }
            });
        }
    }

    /// What the switches and the noise choice do.
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.noise.connect_active_notify(move |switch| {
            let Some(cleaning) = weak.upgrade() else {
                return;
            };
            let writer = &cleaning.writer;
            let chain = writer.chain.borrow().clone();
            if let (Some(chain), false) = (chain, writer.updating.get()) {
                let on = switch.is_active();
                // On in Só a minha voz's place: back to Leve or Alta qualidade.
                let model = (on && chain.view.model == VOXLOCK).then(|| cleaning.quality_model());
                chain.write_noise(&writer.client, switch, on, model.as_deref());
                cleaning.offer_noise_controls(on);
            }
        });
        let weak = Rc::downgrade(self);
        self.quality.connect_active_name_notify(move |quality| {
            if let (Some(cleaning), Some(model)) = (weak.upgrade(), quality.active_name()) {
                cleaning
                    .writer
                    .chain(quality, vec![(MODEL, model.to_string())]);
            }
        });
        let weak = Rc::downgrade(self);
        self.voice.connect_active_notify(move |switch| {
            if let Some(cleaning) = weak
                .upgrade()
                .filter(|cleaning| !cleaning.writer.updating.get())
            {
                cleaning.voice_switched(switch);
            }
        });
        let weak = Rc::downgrade(self);
        self.echo.connect_active_notify(move |switch| {
            let Some(cleaning) = weak.upgrade() else {
                return;
            };
            let on = switch.is_active();
            let filters_on = cleaning
                .writer
                .chain
                .borrow()
                .as_ref()
                .is_some_and(|chain| chain.filters_on);
            let mut sets = Vec::new();
            if on && !filters_on {
                sets.push((SWITCH, switch_word(true)));
            }
            let mode = if on { ECHO_AUTOMATIC } else { ECHO_OFF };
            sets.push((ECHO, mode.to_owned()));
            cleaning.writer.every(switch, sets);
        });
    }

    /// The person turned Só a minha voz on or off with `switch`. On, it
    /// plays only with a voice recorded; otherwise the switch goes back
    /// off while the voice is recorded or the reason it cannot is said.
    /// Off, the noise filter stops and keeps Leve or Alta qualidade.
    fn voice_switched(self: &Rc<Self>, switch: &gtk::Switch) {
        let Some(chain) = self.writer.chain.borrow().clone() else {
            return;
        };
        if !switch.is_active() {
            let model = self.quality_model();
            chain.write_noise(&self.writer.client, switch, false, Some(&model));
            return;
        }
        let recorded = matches!(
            self.standing.borrow().as_ref(),
            Some(Ok(VoicePrint { voice: true, .. }))
        );
        if recorded {
            chain.write_noise(&self.writer.client, switch, true, Some(VOXLOCK));
            return;
        }
        // Turned back off once this change of the switch has run its course:
        // GtkSwitch reports the state it was turning to after its handlers.
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(cleaning) = weak.upgrade() {
                let updating = cleaning.writer.updating.replace(true);
                big_gtk_kit::switch::set_active(&cleaning.voice, false);
                cleaning.writer.updating.set(updating);
            }
        });
        if let Some(choice) = self.choice() {
            voice_print::choose(switch, choice);
        }
    }

    /// Leve or Alta qualidade, as the choice shows it.
    fn quality_model(&self) -> String {
        self.quality
            .active_name()
            .map_or_else(|| crate::programs::LIGHT.to_owned(), String::from)
    }

    /// Só a minha voz for the microphone in use and the chain it plays now;
    /// `None` while either is unknown.
    fn choice(self: &Rc<Self>) -> Option<Choice> {
        let microphone = self.microphone.borrow().clone()?;
        let chain = self.writer.chain.borrow().clone()?;
        let (client, voice) = (self.writer.client.clone(), self.voice.downgrade());
        let use_it = Rc::new(move || {
            if let Some(voice) = voice.upgrade() {
                chain.write_noise(&client, &voice, true, Some(VOXLOCK));
            }
        });
        let weak = Rc::downgrade(self);
        let told = Rc::new(move |standing: &Standing| {
            if let Some(cleaning) = weak.upgrade() {
                cleaning.standing.replace(Some(standing.clone()));
                cleaning.show_standing();
            }
        });
        Some(Choice {
            microphone,
            use_it,
            told,
        })
    }

    /// Ask whether Só a minha voz can be chosen here, unless that is being
    /// asked already.
    pub(super) fn check(self: &Rc<Self>) {
        if self.asking.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let standing = voice_print::standing().await;
            if let Some(cleaning) = weak.upgrade() {
                cleaning.asking.set(false);
                cleaning.standing.replace(Some(standing));
                cleaning.show_standing();
            }
        });
    }

    /// Só a minha voz offered while this computer can use it, else
    /// unavailable with the reason; unavailable while unknown, and without
    /// a chain to play it on. Playing, it stays usable to be turned off.
    fn show_standing(&self) {
        let standing = self.standing.borrow();
        let reason = standing.as_ref().and_then(voice_print::unavailable);
        let line = reason.as_deref().map(voice_print::unavailable_line);
        let usable = self.voice.is_active() || (standing.is_some() && reason.is_none());
        self.voice
            .set_sensitive(usable && self.writer.chain.borrow().is_some());
        self.voice_off.set_visible(line.is_some());
        self.voice_off_text
            .set_text(line.as_deref().unwrap_or_default());
    }

    /// The quality and the intensity usable while the noise filter is `on`,
    /// from the switch's click on: they wait for no write. Each control, so a
    /// screen reader hears them unavailable too.
    fn offer_noise_controls(&self, on: bool) {
        self.quality.set_sensitive(on);
        self.intensity.scale.set_sensitive(on);
        self.intensity.value.set_sensitive(on);
    }

    /// Show the noise filter of `chain`, the one the microphone in use,
    /// called `device`, plays, why it plays Leve in its place when the
    /// engine's `fallback` says, and echo removal as `state` tells; the
    /// intensity moves when the settings are `fresh`.
    pub(super) fn show(
        &self,
        state: &State,
        (chain, fresh): (Option<&MicrophoneChain>, bool),
        (device, fallback): (Option<&str>, Option<&str>),
    ) {
        self.noise.set_sensitive(chain.is_some());
        let voxlock = chain.is_some_and(MicrophoneChain::only_my_voice);
        let noise_on = chain.is_some_and(MicrophoneChain::noise_on) && !voxlock;
        self.offer_noise_controls(noise_on);
        big_gtk_kit::switch::set_active(&self.noise, noise_on);
        let note = if voxlock {
            tr("Only my voice removes it too")
        } else {
            tr("Removes fan, keyboard and other noises.")
        };
        self.noise_note.set_text(&note);
        self.noise
            .update_property(&[gtk::accessible::Property::Description(&note)]);
        big_gtk_kit::switch::set_active(&self.voice, voxlock);
        self.show_standing();
        let fallback = fallback.filter(|_| voxlock);
        self.voice_on.set_visible(voxlock && fallback.is_none());
        self.fallback.set_visible(fallback.is_some());
        self.fallback_text
            .set_text(&fallback.map(fallback_note).unwrap_or_default());
        self.record
            .set_visible(fallback == Some(FALLBACK_VOICE_MISSING));
        if let Some(chain) = chain.filter(|chain| chain.view.model != VOXLOCK) {
            self.quality.set_active_name(Some(&chain.view.model));
        }
        if let Some(chain) = chain {
            let scale = &self.intensity.scale;
            if fresh && !crate::mixer::held(scale) {
                scale.set_value(f64::from(chain.view.mic_intensity));
            }
        }
        let own = chain.is_some_and(|chain| chain.view.own);
        self.scope.set_visible(own);
        if let Some(device) = device.filter(|_| own) {
            self.scope.set_text(
                &tr("Only for {device}, which has filters of its own").replace("{device}", device),
            );
        }
        let shared = state.shared.as_ref();
        self.echo.set_sensitive(shared.is_some());
        big_gtk_kit::switch::set_active(
            &self.echo,
            shared.is_some_and(|shared| shared.mic && shared.echo != ECHO_OFF),
        );
        let note = match shared {
            None => tr("Reading the settings"),
            Some(shared) if shared.echo == ECHO_OFF => echo_off(),
            Some(shared) => canceller_note(shared, state.canceller.as_ref()),
        };
        self.echo_note.set_text(&note);
        self.echo
            .update_property(&[gtk::accessible::Property::Description(&note)]);
    }
}
