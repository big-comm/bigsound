//! Falar's card that cleans the voice: "Tirar ruído de fundo" with Leve or
//! Alta qualidade, the "?" that tells them apart in plain words first, the
//! filter's intensity, and "Remover eco" with what echo removal does now.
use super::{canceller_note, echo_off, switch_word, MicrophoneChain, Writer};
use crate::controls::{Slider, Spec, Unit};
use crate::home::{feature_line, text};
use crate::tr;
use bigsound_core::microphone_chains::{ECHO, INTENSITY, MODEL, SWITCH};
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::rc::{Rc, Weak};

/// Echo removal's mode when it is off, and the one turning it on chooses.
const ECHO_OFF: &str = "off";
const ECHO_AUTOMATIC: &str = "auto";

pub(super) struct Cleaning {
    pub(super) root: gtk::Box,
    noise: gtk::Switch,
    quality: adw::ToggleGroup,
    intensity: Rc<Slider>,
    /// The quality and the intensity, offered while the noise filter runs.
    tuning: gtk::Box,
    echo: gtk::Switch,
    echo_note: gtk::Label,
    /// Said while the microphone in use has filters of its own.
    scope: gtk::Label,
    writer: Rc<Writer>,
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

/// The "?" beside Leve and Alta qualidade, and what it opens.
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
        &tr("Light uses DeepFilterNet3 (DFN3). High quality uses DPDFNet-2 at 48 kHz, which takes about four times the processing of DFN3. The filter delays the voice by 40 to 66 ms."),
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
    let title = text(&[]);
    title.set_text(&tr("Intensity"));
    title.set_hexpand(true);
    let header = gtk::Box::builder().spacing(12).build();
    header.append(&title);
    header.append(&slider.value);
    let line = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    line.append(&header);
    line.append(&slider.scale);
    line.append(&slider.hint);
    (line, slider)
}

impl Cleaning {
    pub(super) fn new(writer: &Rc<Writer>) -> Rc<Self> {
        let (noise_line, noise, _) = feature_line(
            &tr("Remove background noise"),
            &tr("Removes fan, keyboard and other noises."),
        );
        let quality = crate::programs::quality_group(&tr("Noise filter quality"));
        let choice = gtk::Box::builder().spacing(10).build();
        choice.append(&quality);
        choice.append(&help_button());
        let (intensity_line, intensity) = intensity(&Rc::downgrade(writer));
        let tuning = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        tuning.append(&choice);
        tuning.append(&intensity_line);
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
        root.append(&tuning);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&echo_line);
        root.append(&scope);
        let cleaning = Rc::new(Cleaning {
            root,
            noise,
            quality,
            intensity,
            tuning,
            echo,
            echo_note,
            scope,
            writer: writer.clone(),
        });
        cleaning.connect();
        cleaning
    }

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

    /// Show the noise filter of `chain`, the one the microphone in use,
    /// called `device`, plays, and echo removal as `state` tells.
    pub(super) fn show(
        &self,
        state: &State,
        chain: Option<&MicrophoneChain>,
        device: Option<&str>,
    ) {
        self.noise.set_sensitive(chain.is_some());
        let noise_on = chain.is_some_and(MicrophoneChain::noise_on);
        big_gtk_kit::switch::set_active(&self.noise, noise_on);
        self.tuning.set_sensitive(noise_on);
        if let Some(chain) = chain {
            self.quality.set_active_name(Some(&chain.view.model));
            let intensity = f64::from(chain.view.mic_intensity);
            let scale = &self.intensity.scale;
            if !crate::mixer::held(scale) && (scale.value() - intensity).abs() >= 0.5 {
                scale.set_value(intensity);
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
        let note = match shared {
            None => tr("Reading the settings"),
            Some(shared) if shared.echo == ECHO_OFF => echo_off(),
            Some(shared) => canceller_note(shared, state.canceller.as_ref()),
        };
        big_gtk_kit::switch::set_active(
            &self.echo,
            shared.is_some_and(|shared| shared.mic && shared.echo != ECHO_OFF),
        );
        self.echo_note.set_text(&note);
        self.echo
            .update_property(&[gtk::accessible::Property::Description(&note)]);
    }
}
