//! Falar's card that cleans the voice: "Tirar ruído de fundo" with Leve,
//! Alta qualidade or Só a minha voz, the "?" that tells them apart in plain
//! words first, the filter's intensity, or, while Só a minha voz is the
//! model, what it does with Gravar de novo and Apagar minha voz, and
//! "Remover eco" with what echo removal does now.
use super::voice_print::{self, Choice, Standing};
use super::{canceller_note, echo_off, switch_word, MicrophoneChain, Writer};
use crate::client::{send, Command};
use crate::controls::{titled_slider, Slider, Spec, Unit};
use crate::home::{feature_line, text};
use crate::tr;
use bigsound_audio::GlobalId;
use bigsound_core::metadata::{FALLBACK_PLUGIN_MISSING, FALLBACK_VOICE_MISSING};
use bigsound_core::microphone_chains::{VoicePrint, ECHO, INTENSITY, MODEL, SWITCH, VOXLOCK};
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
    quality: adw::ToggleGroup,
    /// Why Só a minha voz cannot be chosen, while it cannot.
    voice_off: gtk::Box,
    voice_off_text: gtk::Label,
    /// While Só a minha voz is the model: what it does, with Gravar de novo
    /// and Apagar minha voz.
    voice_on: gtk::Box,
    /// While the microphone plays Leve in place of Só a minha voz: why,
    /// with Gravar a sua voz when a voice is what it lacks.
    fallback: gtk::Box,
    fallback_text: gtk::Label,
    record: gtk::Button,
    intensity_line: gtk::Box,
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
    let voice = text(&[]);
    voice.set_max_width_chars(44);
    voice.set_markup(
        &glib::markup_escape_text(&tr("{name} (experimental): learns your voice and removes the others, like people talking nearby or the TV. Needs a fast computer."))
            .replace(
                "{name}",
                &format!("<b>{}</b>", glib::markup_escape_text(&tr("Only my voice"))),
            ),
    );
    column.append(&voice);
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    column.append(&said(
        &["dim-label", "caption"],
        &tr("Technical details"),
        &tr("Light uses DeepFilterNet3 (about 40 ms of delay). High quality uses DPDFNet-2 at 48 kHz (about 60 ms; some 5 times the processing). Only my voice uses VoxLock (learns from 3 s of your voice; about 24 ms of delay, a whole processor core)."),
    ));
    let name = tr("What Light, High quality and Only my voice are");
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
    let line = gtk::Box::builder()
        .spacing(10)
        .visible(false)
        .css_classes(["advice", "caution"])
        .build();
    line.append(
        &gtk::Image::builder()
            .icon_name("dialog-warning-symbolic")
            .valign(gtk::Align::Start)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let said = text(&[]);
    said.set_hexpand(true);
    said.set_selectable(true);
    line.append(&said);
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

/// What Só a minha voz does, with Gravar de novo and Apagar minha voz,
/// hidden.
fn voice_on() -> (gtk::Box, gtk::Button, gtk::Button) {
    let about = text(&[]);
    about.set_text(&tr(
        "Keeps only your voice: other voices near you and the TV are removed.",
    ));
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
    let actions = gtk::Box::builder().spacing(12).build();
    actions.append(&record_again);
    actions.append(&delete);
    let line = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .visible(false)
        .css_classes(["voice-print-on"])
        .build();
    line.append(&about);
    line.append(&actions);
    (line, record_again, delete)
}

impl Cleaning {
    pub(super) fn new(writer: &Rc<Writer>) -> Rc<Self> {
        let (noise_line, noise, _) = feature_line(
            &tr("Remove background noise"),
            &tr("Removes fan, keyboard and other noises."),
        );
        // The card's main switch stands out with the tile of what it cleans.
        noise_line.prepend(
            &gtk::Image::builder()
                .icon_name("microphone-sensitivity-high-symbolic")
                .pixel_size(20)
                .valign(gtk::Align::Start)
                .css_classes(["icon-tile", "accent-tile", "small"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        let quality = crate::programs::microphone_quality_group(&tr("Noise filter quality"), true);
        // The "?" moves under the choice where the window is too narrow for both.
        let choice = adw::WrapBox::builder()
            .child_spacing(10)
            .line_spacing(8)
            .build();
        choice.append(&quality);
        choice.append(&help_button());
        let (voice_off, voice_off_text) = voice_off();
        let (voice_on, record_again, delete) = voice_on();
        let (fallback, fallback_text, record) = fallback();
        let (intensity_line, intensity) = intensity(&Rc::downgrade(writer));
        let (echo_line, echo, echo_note) = feature_line(&tr("Remove echo"), "");
        let scope = text(&["dim-label", "caption"]);
        scope.set_visible(false);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .accessible_role(gtk::AccessibleRole::Group)
            .css_classes(["card", "listen-block"])
            .build();
        root.update_property(&[gtk::accessible::Property::Label(&tr("Voice cleaning"))]);
        root.append(&noise_line);
        root.append(&choice);
        root.append(&voice_off);
        root.append(&voice_on);
        root.append(&fallback);
        root.append(&intensity_line);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&echo_line);
        root.append(&scope);
        let cleaning = Rc::new(Cleaning {
            root,
            noise,
            quality,
            voice_off,
            voice_off_text,
            voice_on,
            fallback,
            fallback_text,
            record,
            intensity_line,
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

    /// What Gravar de novo `again`, Gravar a sua voz and Apagar minha voz
    /// `delete` do.
    fn connect_voice(self: &Rc<Self>, again: &gtk::Button, delete: &gtk::Button) {
        let weak = Rc::downgrade(self);
        delete.connect_clicked(move |button| {
            let weak = weak.clone();
            voice_print::delete(button, move || {
                if let Some(cleaning) = weak.upgrade() {
                    crate::client::refresh(&cleaning.writer.client);
                    cleaning.check();
                    cleaning.quality.grab_focus();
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
                chain.write_noise(&writer.client, switch, switch.is_active());
                cleaning.offer_noise_controls(switch.is_active());
            }
        });
        let weak = Rc::downgrade(self);
        self.quality.connect_active_name_notify(move |quality| {
            if let (Some(cleaning), Some(model)) = (weak.upgrade(), quality.active_name()) {
                cleaning.chosen(quality, &model);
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

    /// The person chose `model` in `quality`. Só a minha voz is written
    /// only with a voice recorded; otherwise the choice goes back to the
    /// model the chain plays.
    fn chosen(self: &Rc<Self>, quality: &adw::ToggleGroup, model: &str) {
        if model != VOXLOCK || self.writer.updating.get() {
            self.writer.chain(quality, vec![(MODEL, model.to_owned())]);
            return;
        }
        let recorded = matches!(
            self.standing.borrow().as_ref(),
            Some(Ok(VoicePrint { voice: true, .. }))
        );
        if recorded {
            self.writer
                .chain(quality, vec![(MODEL, VOXLOCK.to_owned())]);
            return;
        }
        self.show_model();
        if let Some(choice) = self.choice() {
            voice_print::choose(quality, choice);
        }
    }

    /// Só a minha voz for the microphone in use and the chain it plays now;
    /// `None` while either is unknown.
    fn choice(self: &Rc<Self>) -> Option<Choice> {
        let microphone = self.microphone.borrow().clone()?;
        let owner = self.writer.owner()?;
        let (client, quality) = (self.writer.client.clone(), self.quality.downgrade());
        let use_it = Rc::new(move || {
            if let Some(quality) = quality.upgrade() {
                let sets = vec![(MODEL, VOXLOCK.to_owned())];
                send(&client, &quality, Command::Chain(owner.clone(), sets));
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

    /// The model the chain plays, chosen again without writing it.
    fn show_model(&self) {
        let model = self
            .writer
            .chain
            .borrow()
            .as_ref()
            .map(|chain| chain.view.model.clone());
        let updating = self.writer.updating.replace(true);
        self.quality.set_active_name(model.as_deref());
        self.writer.updating.set(updating);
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
    /// unavailable with the reason; unavailable while unknown.
    fn show_standing(&self) {
        let standing = self.standing.borrow();
        let reason = standing.as_ref().and_then(voice_print::unavailable);
        let line = reason.as_deref().map(voice_print::unavailable_line);
        if let Some(toggle) = self.quality.toggle_by_name(VOXLOCK) {
            toggle.set_enabled(standing.is_some() && reason.is_none());
            toggle.set_description(line.as_deref().unwrap_or_default());
        }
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
        let noise_on = chain.is_some_and(MicrophoneChain::noise_on);
        self.offer_noise_controls(noise_on);
        big_gtk_kit::switch::set_active(&self.noise, noise_on);
        let voxlock = chain.is_some_and(|chain| chain.view.model == VOXLOCK);
        let fallback = fallback.filter(|_| voxlock && noise_on);
        self.voice_on.set_visible(voxlock && fallback.is_none());
        self.fallback.set_visible(fallback.is_some());
        self.fallback_text
            .set_text(&fallback.map(fallback_note).unwrap_or_default());
        self.record
            .set_visible(fallback == Some(FALLBACK_VOICE_MISSING));
        self.intensity_line.set_visible(!voxlock);
        if let Some(chain) = chain {
            self.quality.set_active_name(Some(&chain.view.model));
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
