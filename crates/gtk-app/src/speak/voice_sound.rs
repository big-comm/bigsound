//! Som da voz: Natural, Podcast or Personalizado, a line that says what the
//! one chosen does, and in Personalizado the bands of the equalizer. Each
//! is a preset of the microphone app's equalizer on the chain the
//! microphone in use plays.
use super::{MicrophoneChain, Writer};
use crate::controls::Slider;
use crate::devices::chain::{amount_row, band_sliders, gains};
use crate::tr;
use bigsound_core::microphone_chains::{ChainView, EQUALIZER, EQUALIZER_BANDS, EQUALIZER_PRESET};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

/// The ready-made sounds of the voice the microphone app offers, by the
/// equalizer preset each plays; [`CUSTOM`] plays the bands as set.
const NATURAL: &str = "flat";
const PODCAST: &str = "podcast";
const CUSTOM: &str = "custom";

/// A sound of the voice: its preset, its label, what it does, and the
/// line Falar's row says of it.
struct Sound {
    name: &'static str,
    label: String,
    about: String,
    line: String,
}

/// The sounds of the voice, in the order they are offered.
fn sounds() -> [Sound; 3] {
    [
        Sound {
            name: NATURAL,
            label: tr("Natural"),
            about: tr("Your voice as it is"),
            line: tr("Natural: your voice as it is"),
        },
        Sound {
            name: PODCAST,
            label: tr("Podcast"),
            about: tr("More body and brightness, as on the radio"),
            line: tr("Podcast: more body and brightness, as on the radio"),
        },
        Sound {
            name: CUSTOM,
            label: tr("Custom"),
            about: tr("Adjusted by you in the bands below"),
            line: tr("Custom: adjusted by you"),
        },
    ]
}

/// The sound named `name`.
fn sound(name: &str) -> Option<Sound> {
    sounds().into_iter().find(|sound| sound.name == name)
}

pub(super) struct VoiceSound {
    pub(super) page: adw::PreferencesPage,
    sound: adw::ToggleGroup,
    about: gtk::Label,
    bands_group: adw::PreferencesGroup,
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
        let about = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["caption", "dim-label"])
            .build();
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        column.append(&sound);
        column.append(&about);
        let group = adw::PreferencesGroup::builder().title(&title).build();
        group.add(&column);
        // Each band writes all ten gains, which only the page holds.
        let bands = band_sliders(|| |_: &Slider| {});
        let bands_group = adw::PreferencesGroup::builder()
            .title(tr("Equalizer bands"))
            .visible(false)
            .build();
        for band in &bands {
            bands_group.add(&amount_row(band));
        }
        let page = adw::PreferencesPage::new();
        page.add(&group);
        page.add(&bands_group);
        let voice = Rc::new(VoiceSound {
            page,
            sound,
            about,
            bands_group,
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
        self.bands_group.set_visible(name == CUSTOM);
    }

    /// Show the sound of `chain`, the one the microphone in use plays; the
    /// bands move when it is `fresh`.
    pub(super) fn show(&self, chain: Option<&MicrophoneChain>, fresh: bool) {
        self.page.set_sensitive(chain.is_some());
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

    /// The row's line on Falar: the sound `view` plays and what it does.
    pub(super) fn said(view: &ChainView) -> String {
        sound(voice_sound(view))
            .map(|sound| sound.line)
            .unwrap_or_default()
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

    /// Oracle: the microphone app's window, which shows Natural for an
    /// equalizer off or flat and Custom for any preset it does not offer.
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
