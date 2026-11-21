//! The card of the voice filter's settings in Programas, shown while a
//! program has its voice highlighted: which programs, Leve or Alta
//! qualidade, the intensity, and "Juntar os dois lados". They apply to
//! every program with its voice highlighted.
use super::card::card_box;
use super::{quality_group, MODELS, VOICE_FILTER_MODELS};
use crate::controls::{titled_slider, Slider, Spec, Unit};
use crate::home::{feature_line, text};
use crate::naming::icon;
use crate::tr;
use crate::voice::{send, VoiceCommand, VoiceLink};
use bigsound_core::metadata::VoiceFilter;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub(super) struct VoiceCard {
    pub(super) root: gtk::Box,
    /// Which programs the filter cleans, or that it is starting.
    about: gtk::Label,
    quality: adw::ToggleGroup,
    intensity: Rc<Slider>,
    mono: gtk::Switch,
    /// Set while the card shows the settings, which it then does not write.
    updating: Rc<Cell<bool>>,
    link: Weak<VoiceLink>,
}

/// The card's tile, "Destacar a voz" and, under it, the line that says
/// which programs.
fn head() -> (gtk::Box, gtk::Label) {
    let tile = gtk::Image::builder()
        .gicon(&icon(&[
            "view-conversation-balloon-symbolic",
            "user-available-symbolic",
        ]))
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile", "small"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let title = text(&["heading"]);
    title.set_text(&tr("Highlight the voice"));
    let about = text(&["dim-label", "caption"]);
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    words.append(&title);
    words.append(&about);
    let head = gtk::Box::builder().spacing(12).build();
    head.append(&tile);
    head.append(&words);
    (head, about)
}

/// "Qualidade" before `quality`, at the end of its line.
fn quality_line(quality: &adw::ToggleGroup) -> gtk::Box {
    let title = text(&[]);
    title.set_text(&tr("Quality"));
    title.set_hexpand(true);
    let line = gtk::Box::builder().spacing(12).build();
    line.append(&title);
    line.append(quality);
    line
}

impl VoiceCard {
    /// The card, hidden, whose writes go through `link`.
    pub(super) fn new(link: &Weak<VoiceLink>) -> Rc<Self> {
        let updating = Rc::new(Cell::new(false));
        let (head, about) = head();
        let quality = quality_group(&tr("Quality of the voice highlighting of the programs"));
        let mut spec = Spec::new("intensity", "", "", 0.0, 100.0, 1.0, 1.0, Unit::Percent);
        spec.title = tr("Intensity of the voice highlighting of the programs");
        let (writes, shown) = (link.clone(), updating.clone());
        let intensity = Slider::new(spec, gtk::Orientation::Horizontal, false, move |slider| {
            if !shown.get() {
                let percent = slider.scale.value().round().to_string();
                send(
                    &writes,
                    &slider.scale,
                    VoiceCommand::Setting("intensity", percent),
                );
            }
        });
        let (mono_line, mono, _) = feature_line(
            &tr("Join both sides"),
            &tr("Joins both sides into one and uses half the processing"),
        );
        mono.update_property(&[gtk::accessible::Property::Label(&tr(
            "Join both sides in the filter",
        ))]);
        let root = card_box();
        root.set_visible(false);
        root.set_spacing(12);
        root.update_property(&[gtk::accessible::Property::Label(&tr(
            "Settings of the voice highlighting of the programs",
        ))]);
        root.append(&head);
        root.append(&quality_line(&quality));
        root.append(&titled_slider(&tr("Intensity"), &intensity));
        root.append(&mono_line);
        let card = Rc::new(VoiceCard {
            root,
            about,
            quality,
            intensity,
            mono,
            updating,
            link: link.clone(),
        });
        card.connect();
        card
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.quality.connect_active_name_notify(move |quality| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            if let Some(model) = quality.active_name().filter(|_| !card.updating.get()) {
                send(
                    &card.link,
                    quality,
                    VoiceCommand::Setting("model", model.into()),
                );
            }
        });
        let weak = Rc::downgrade(self);
        self.mono.connect_active_notify(move |mono| {
            let Some(card) = weak.upgrade() else {
                return;
            };
            if !card.updating.get() {
                let channels = if mono.is_active() { "mono" } else { "stereo" };
                send(
                    &card.link,
                    mono,
                    VoiceCommand::Setting("channels", channels.into()),
                );
            }
        });
    }

    /// Show the card while `shown`: the programs `cleaned`, or that the
    /// filter is `starting`, and the filter's `settings` once told.
    pub(super) fn show(
        &self,
        shown: bool,
        (starting, cleaned): (bool, &[String]),
        settings: Option<&VoiceFilter>,
    ) {
        self.root.set_visible(shown);
        self.about.set_text(&if starting {
            tr("Starting the voice filter")
        } else {
            tr("Reduces noise and background sounds in {programs}")
                .replace("{programs}", &cleaned.join(", "))
        });
        let Some(settings) = settings else {
            return;
        };
        self.updating.set(true);
        self.quality.set_active_name(
            MODELS[..VOICE_FILTER_MODELS]
                .contains(&settings.model.as_str())
                .then_some(settings.model.as_str()),
        );
        big_gtk_kit::switch::set_active(&self.mono, settings.channels == "mono");
        self.intensity
            .scale
            .set_value(f64::from(settings.intensity));
        self.updating.set(false);
    }
}
