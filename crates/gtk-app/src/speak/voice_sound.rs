//! Falar's card Som da voz: Natural, Podcast or Personalizado, a line that
//! says what the one chosen does, and in Personalizado the bands of the
//! equalizer under it. Each is a preset of the microphone app's equalizer
//! on the chain the microphone in use plays.
use super::{MicrophoneChain, Writer};
use crate::controls::{Slider, titled_slider};
use crate::devices::chain::{band_name, band_sliders, gains};
use crate::home::text;
use crate::tr;
use bigsound_core::microphone_chains::{
    ChainView, EQUALIZER, EQUALIZER_BANDS, EQUALIZER_BANDS_HZ, EQUALIZER_PRESET,
};
use gtk::prelude::*;
use libadwaita as adw;
use std::rc::Rc;

/// The ready-made sounds of the voice the microphone app offers, by the
/// equalizer preset each plays; [`CUSTOM`] plays the bands as set.
const NATURAL: &str = "flat";
const PODCAST: &str = "podcast";
const CUSTOM: &str = "custom";

/// A sound of the voice: its preset, its label and what it does.
struct Sound {
    name: &'static str,
    label: String,
    about: String,
}

/// The sounds of the voice, in the order they are offered.
fn sounds() -> [Sound; 3] {
    [
        Sound {
            name: NATURAL,
            label: tr("Natural"),
            about: tr("Your voice as it is"),
        },
        Sound {
            name: PODCAST,
            label: tr("Podcast"),
            about: tr("More body and brightness, as on the radio"),
        },
        Sound {
            name: CUSTOM,
            label: tr("Custom"),
            about: tr("Adjusted by you in the bands below"),
        },
    ]
}

/// The sound named `name`.
fn sound(name: &str) -> Option<Sound> {
    sounds().into_iter().find(|sound| sound.name == name)
}

pub(super) struct VoiceSound {
    pub(super) root: gtk::Box,
    sound: adw::ToggleGroup,
    about: gtk::Label,
    /// The equalizer's bands, shown in Personalizado.
    bands_box: gtk::Box,
    bands: Vec<Rc<Slider>>,
}

impl VoiceSound {
    pub(super) fn new(writer: &Rc<Writer>) -> Rc<Self> {
        let title = tr("Voice sound");
        let sound = adw::ToggleGroup::builder()
            .homogeneous(true)
            .css_classes(["round"])
            .build();
        for each in sounds() {
            sound.add(
                adw::Toggle::builder()
                    .name(each.name)
                    .label(each.label)
                    .build(),
            );
        }
        sound
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&title)]);
        let heading = text(&["heading"]);
        heading.set_text(&title);
        let about = text(&["caption", "dim-label"]);
        // Each band writes all ten gains, which only the card holds.
        let bands = band_sliders(|| |_: &Slider| {});
        let bands_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        bands_box.update_property(&[gtk::accessible::Property::Label(&tr("Equalizer"))]);
        // The card names the equalizer once; each band shows its frequency.
        for (band, hz) in bands.iter().zip(EQUALIZER_BANDS_HZ) {
            bands_box.append(&titled_slider(&band_name(hz), band));
        }
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .accessible_role(gtk::AccessibleRole::Group)
            .css_classes(["card", "listen-block"])
            .build();
        root.update_property(&[gtk::accessible::Property::Label(&title)]);
        root.append(&heading);
        root.append(&sound);
        root.append(&about);
        root.append(&bands_box);
        let voice = Rc::new(VoiceSound {
            root,
            sound,
            about,
            bands_box,
            bands,
        });
        voice.connect(writer);
        voice
    }

    fn connect(self: &Rc<Self>, writer: &Rc<Writer>) {
        let (weak, writer_weak) = (Rc::downgrade(self), Rc::downgrade(writer));
        self.sound.connect_active_name_notify(move |sound| {
            let (Some(voice), Some(writer), Some(name)) =
                (weak.upgrade(), writer_weak.upgrade(), sound.active_name())
            else {
                return;
            };
            voice.show_sound(&name);
            writer.chain(sound, sound_sets(&name, gains(&voice.bands)));
        });
        for band in &self.bands {
            let (weak, writer) = (Rc::downgrade(self), Rc::downgrade(writer));
            band.scale.connect_value_changed(move |_| {
                if let (Some(voice), Some(writer)) = (weak.upgrade(), writer.upgrade()) {
                    writer.drag(EQUALIZER_BANDS, gains(&voice.bands));
                }
            });
        }
    }

    /// What the sound `name` does, and its bands while it is Custom.
    fn show_sound(&self, name: &str) {
        let about = sound(name).map(|sound| sound.about).unwrap_or_default();
        self.about.set_text(&about);
        self.sound
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Description(&about)]);
        self.bands_box.set_visible(name == CUSTOM);
    }

    /// Show the sound of `chain`, the one the microphone in use plays; the
    /// bands move when it is `fresh`.
    pub(super) fn show(&self, chain: Option<&MicrophoneChain>, fresh: bool) {
        self.root.set_sensitive(chain.is_some());
        let Some(chain) = chain else {
            return;
        };
        let name = voice_sound(&chain.view);
        self.sound.set_active_name(Some(name));
        self.show_sound(name);
        if !fresh {
            return;
        }
        for (band, gain) in self.bands.iter().zip(&chain.view.mic_eq_bands) {
            let gain = f64::from(*gain);
            if !crate::mixer::held(&band.scale) {
                band.scale.set_value(gain);
            }
        }
    }
}

/// The ready-made sound of the voice `chain` plays: Natural with the
/// equalizer off or flat, Podcast with its curve, Custom with any other.
fn voice_sound(chain: &ChainView) -> &'static str {
    if !chain.mic_equalizer || chain.mic_eq_preset == NATURAL {
        NATURAL
    } else if chain.mic_eq_preset == PODCAST {
        PODCAST
    } else {
        CUSTOM
    }
}

/// What the sound `name` sets: its preset and the equalizer, or for
/// Custom the bands now shown, `gains`, which keep the equalizer as it is.
fn sound_sets(name: &str, gains: String) -> Vec<(&'static str, String)> {
    match name {
        NATURAL => vec![
            (EQUALIZER_PRESET, NATURAL.to_owned()),
            (EQUALIZER, "off".to_owned()),
        ],
        PODCAST => vec![
            (EQUALIZER_PRESET, PODCAST.to_owned()),
            (EQUALIZER, "on".to_owned()),
        ],
        _ => vec![(EQUALIZER_BANDS, gains), (EQUALIZER, "on".to_owned())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Natural for an equalizer off or flat, Personalizado for any preset
    /// Som da voz does not offer.
    #[test]
    fn voice_sound_reads_the_equalizer() {
        let chain = |on: bool, preset: &str| ChainView {
            mic_equalizer: on,
            mic_eq_preset: preset.into(),
            ..ChainView::default()
        };
        let rows = [
            (false, "podcast", NATURAL),
            (true, "flat", NATURAL),
            (true, "podcast", PODCAST),
            (true, "custom", CUSTOM),
            (true, "warm", CUSTOM),
        ];
        for (on, preset, sound) in rows {
            assert_eq!(voice_sound(&chain(on, preset)), sound, "{on} {preset}");
        }
    }

    #[test]
    fn sound_sets_name_preset_and_switch() {
        assert_eq!(
            sound_sets(PODCAST, String::new()),
            [
                (EQUALIZER_PRESET, "podcast".to_owned()),
                (EQUALIZER, "on".to_owned())
            ]
        );
        assert_eq!(
            sound_sets(NATURAL, String::new()),
            [
                (EQUALIZER_PRESET, "flat".to_owned()),
                (EQUALIZER, "off".to_owned())
            ]
        );
        assert_eq!(
            sound_sets(CUSTOM, "1,2".into())[0],
            (EQUALIZER_BANDS, "1,2".to_owned())
        );
    }
}
