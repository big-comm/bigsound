//! Entrada's "Filtros de todos os microfones": the microphone app's
//! filters, which every microphone without filters of its own follows,
//! with ready-made sounds of the voice, and how many microphones follow
//! them now.
use super::chain::Chain;
use crate::client::{send, Client, Command};
use crate::tr;
use bigsound_core::microphone_chains::{
    ChainView, Owner, EQUALIZER, EQUALIZER_BANDS, EQUALIZER_PRESET,
};
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// The ready-made sounds of the voice the microphone app offers, by the
/// equalizer preset each plays; [`CUSTOM`] plays the bands as set.
const NATURAL: &str = "flat";
const PODCAST: &str = "podcast";
const CUSTOM: &str = "custom";

pub(super) struct EveryMicrophone {
    pub(super) group: adw::PreferencesGroup,
    sound: adw::ToggleGroup,
    chain: Rc<Chain>,
    updating: Cell<bool>,
    client: Weak<Client>,
}

/// An action row named `title`, `group` its suffix, named after it too.
fn choice_row(title: &str, group: &adw::ToggleGroup) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .activatable(false)
        .build();
    group.set_valign(gtk::Align::Center);
    group
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    row.add_suffix(group);
    row
}

/// A toggle group of `toggles`, each its name and label.
fn toggle_group(toggles: [(&str, String); 3]) -> adw::ToggleGroup {
    let group = adw::ToggleGroup::builder().css_classes(["small"]).build();
    for (name, label) in toggles {
        group.add(adw::Toggle::builder().name(name).label(label).build());
    }
    group
}

impl EveryMicrophone {
    pub(super) fn new(client: &Weak<Client>) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Filters of every microphone"))
            .build();
        let sound = toggle_group([
            (NATURAL, tr("Natural")),
            (PODCAST, tr("Podcast")),
            (CUSTOM, tr("Custom")),
        ]);
        // A subtitle beside the toggles would squeeze their words.
        if let Some(custom) = sound.toggle_by_name(CUSTOM) {
            custom.set_tooltip(&tr("Custom plays the equalizer bands of More filters"));
        }
        let sound_row = choice_row(&tr("Voice sound"), &sound);
        let chain = Chain::of_every(client, &[sound_row.upcast()]);
        for row in &chain.rows {
            group.add(row);
        }
        chain.connect();
        let shared = Rc::new(EveryMicrophone {
            group,
            sound,
            chain,
            updating: Cell::new(false),
            client: client.clone(),
        });
        shared.connect();
        shared
    }

    /// What the sound of the voice writes.
    fn connect(self: &Rc<Self>) {
        let shared = Rc::downgrade(self);
        self.sound.connect_active_name_notify(move |sound| {
            if let (Some(shared), Some(name)) = (shared.upgrade(), sound.active_name()) {
                let sets = sound_sets(&name, shared.chain.gains());
                shared.write(sound, sets);
            }
        });
    }

    fn write(&self, widget: &impl IsA<gtk::Widget>, sets: Vec<(&'static str, String)>) {
        if !self.updating.get() {
            send(&self.client, widget, Command::Chain(Owner::Every, sets));
        }
    }

    /// Show the app's filters and who follows them, as `state` tells.
    pub(super) fn show(&self, state: &State) {
        self.group.set_description(Some(&description(state)));
        let shared = state.shared.as_ref();
        self.chain.show_view(shared.map(|shared| &shared.chain));
        self.sound.set_sensitive(shared.is_some());
        let Some(shared) = shared else {
            return;
        };
        self.updating.set(true);
        self.sound.set_active_name(Some(voice_sound(&shared.chain)));
        self.updating.set(false);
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

/// How many of the microphones `processing.lua` tells of follow the app's
/// filters, and how many have their own.
fn followers(state: &State) -> (usize, usize) {
    let own = state
        .microphones
        .keys()
        .filter(|key| state.chains.get(*key).is_some_and(|view| view.own))
        .count();
    (state.microphones.len() - own, own)
}

/// Who follows the app's filters, or why they are not known.
fn description(state: &State) -> String {
    if let Some(error) = state.shared_error.as_ref().or(state.chains_error.as_ref()) {
        return tr("Could not read the settings: {error}").replace("{error}", error);
    }
    if state.shared.is_none() {
        return tr("Reading the settings");
    }
    let (following, own) = followers(state);
    if following + own == 0 {
        return tr("Microphones without filters of their own follow these");
    }
    let mut sentences = vec![if following == 0 {
        tr("No microphone follows these filters now.")
    } else {
        gettextrs::ngettext(
            "{count} microphone follows these filters now.",
            "{count} microphones follow these filters now.",
            u32::try_from(following).unwrap_or(u32::MAX),
        )
        .replace("{count}", &following.to_string())
    }];
    if own > 0 {
        sentences.push(
            gettextrs::ngettext(
                "{count} microphone has filters of its own.",
                "{count} microphones have filters of their own.",
                u32::try_from(own).unwrap_or(u32::MAX),
            )
            .replace("{count}", &own.to_string()),
        );
    }
    sentences.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_core::metadata::Capturing;
    use bigsound_core::microphone_chains::{ChainView, SharedView};

    fn state(own: &[bool]) -> State {
        let mut state = State {
            shared: Some(SharedView::default()),
            ..State::default()
        };
        for (n, own) in own.iter().enumerate() {
            let key = format!("mic{n}");
            state.microphones.insert(key.clone(), Capturing::default());
            let view = ChainView {
                own: *own,
                ..ChainView::default()
            };
            state.chains.insert(key, view);
        }
        state
    }

    /// Oracle: the microphones counted by hand in each row.
    #[test]
    fn description_counts_followers() {
        let rows: [(&[bool], &str); 4] = [
            (&[], "Microphones without filters of their own follow these"),
            (&[false], "1 microphone follows these filters now."),
            (
                &[false, false, true],
                "2 microphones follow these filters now. 1 microphone has filters of its own.",
            ),
            (
                &[true, true],
                "No microphone follows these filters now. 2 microphones have filters of their own.",
            ),
        ];
        for (own, said) in rows {
            assert_eq!(description(&state(own)), said, "{own:?}");
        }
    }

    #[test]
    fn description_says_unknown_and_errors() {
        let mut reading = state(&[false]);
        reading.shared = None;
        assert_eq!(description(&reading), "Reading the settings");
        reading.chains_error = Some("broken".into());
        assert_eq!(description(&reading), "Could not read the settings: broken");
    }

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
