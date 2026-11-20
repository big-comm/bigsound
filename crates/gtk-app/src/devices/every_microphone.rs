//! Entrada's "Filtros de todos os microfones": the microphone app's master
//! switch, its filters, which every microphone without filters of its own
//! follows, with the noise model's voice gate, ready-made sounds of the
//! voice, echo cancellation, and how many microphones follow them now.
use super::chain::Chain;
use crate::client::{drag_chain, send, Client, Command};
use crate::controls::{slider_row, switch_row, titled_row};
use crate::{n, tr};
use bigsound_core::metadata::Hosted;
use bigsound_core::microphone_chains::{
    ChainView, Owner, SharedView, DFN3_RECOMMENDED, ECHO, ECHO_MODES, EQUALIZER, EQUALIZER_BANDS,
    EQUALIZER_PRESET, SWITCH, VOICE_GATE, VOICE_SENSITIVITY, VOICE_SENSITIVITY_MAX,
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

/// What each [`VOICE_SENSITIVITY`] is called, from 1.
const SENSITIVITIES: [&str; VOICE_SENSITIVITY_MAX as usize] = [
    n("Very sensitive"),
    n("Sensitive"),
    n("Normal"),
    n("Strict"),
    n("Very strict"),
];

pub(super) struct EveryMicrophone {
    pub(super) group: adw::PreferencesGroup,
    switch: gtk::Switch,
    sound: adw::ToggleGroup,
    echo: adw::ToggleGroup,
    /// What the echo canceller does now, under its modes.
    outcome: gtk::Label,
    voice_gate: VoiceGate,
    /// Shown while DFN3 runs tunings set on the command line, with the
    /// button that restores the recommended ones.
    tuned: adw::ActionRow,
    restore: gtk::Button,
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

/// Echo cancellation's row: its title and `modes` on one line, and under
/// them the label of what the canceller does, where a long note cannot
/// squeeze the modes.
fn outcome_row(modes: &adw::ToggleGroup) -> (adw::PreferencesRow, gtk::Label) {
    let title = tr("Echo cancellation");
    modes.set_valign(gtk::Align::Center);
    modes
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&title)]);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(
        &gtk::Label::builder()
            .label(&title)
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .build(),
    );
    line.append(modes);
    let outcome = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_start(12)
        .margin_end(12)
        .margin_top(8)
        .margin_bottom(8)
        .build();
    body.append(&line);
    body.append(&outcome);
    (titled_row(&title, &body), outcome)
}

/// Ruídos que ainda passam: the noise model's voice gate, with how readily
/// it hears a voice.
struct VoiceGate {
    switch: gtk::Switch,
    row: adw::ActionRow,
    detection: gtk::Scale,
    detection_row: adw::PreferencesRow,
    level: gtk::Label,
    /// The gate and sensitivity shown last: the slider moves only when
    /// they change, so a reading during a drag leaves it where it is.
    shown: Cell<Option<(bool, u8)>>,
}

impl VoiceGate {
    fn new() -> Self {
        let switch = gtk::Switch::new();
        let row = switch_row(
            &switch,
            &tr("Noise that still gets through"),
            &tr("Mutes leftover noise while you are not talking."),
        );
        let detection = crate::scale::page_scale(
            gtk::Orientation::Horizontal,
            1.0,
            f64::from(VOICE_SENSITIVITY_MAX),
            1.0,
        );
        detection.set_digits(0);
        detection.set_round_digits(0);
        detection.set_draw_value(false);
        for level in 1..=VOICE_SENSITIVITY_MAX {
            detection.add_mark(f64::from(level), gtk::PositionType::Bottom, None);
        }
        let title = tr("Voice detection");
        detection.update_property(&[gtk::accessible::Property::Label(&title)]);
        let level = gtk::Label::new(None);
        let detection_row = slider_row(
            &title,
            &tr(
                "Sensitive keeps quiet voices and lets more noise through; strict mutes more noise and may cut faint words.",
            ),
            &level,
            &detection,
            None,
        );
        VoiceGate {
            switch,
            row,
            detection,
            detection_row,
            level,
            shown: Cell::new(None),
        }
    }

    /// The sensitivity the slider holds.
    fn sensitivity(&self) -> u8 {
        (self.detection.value().round() as u8).clamp(1, VOICE_SENSITIVITY_MAX)
    }

    /// Name the sensitivity the slider holds, and offer it only while the
    /// gate is on.
    fn show_level(&self) {
        let name = tr(SENSITIVITIES[usize::from(self.sensitivity() - 1)]);
        self.level.set_text(&name);
        self.detection
            .update_property(&[gtk::accessible::Property::ValueText(&name)]);
        let offered = self.row.is_sensitive() && self.switch.is_active();
        self.detection_row.set_sensitive(offered);
        self.detection.set_sensitive(offered);
    }

    /// Show the gate of `shared`, offered while the noise filter is on.
    fn show(&self, shared: &SharedView) {
        self.row.set_sensitive(shared.chain.denoiser);
        self.switch.set_sensitive(shared.chain.denoiser);
        let read = (shared.voice_gate, shared.voice_sensitivity);
        if self.shown.replace(Some(read)) != Some(read) {
            big_gtk_kit::switch::set_active(&self.switch, read.0);
            self.detection.set_value(f64::from(read.1));
        }
        self.show_level();
    }
}

/// A toggle group of `toggles`, each its name and label.
fn toggle_group(toggles: [(&str, String); 3]) -> adw::ToggleGroup {
    let group = adw::ToggleGroup::builder().css_classes(["small"]).build();
    for (name, label) in toggles {
        group.add(adw::Toggle::builder().name(name).label(label).build());
    }
    group
}

/// The sound of the voice: its ready-made sounds and its row.
fn voice_sound_row() -> (adw::ToggleGroup, adw::ActionRow) {
    let sound = toggle_group([
        (NATURAL, tr("Natural")),
        (PODCAST, tr("Podcast")),
        (CUSTOM, tr("Custom")),
    ]);
    // A subtitle beside the toggles would squeeze their words.
    if let Some(custom) = sound.toggle_by_name(CUSTOM) {
        custom.set_tooltip(&tr("Custom plays the equalizer bands of More filters"));
    }
    let row = choice_row(&tr("Voice sound"), &sound);
    (sound, row)
}

/// The note shown while command-line DFN3 tunings replace the recommended
/// ones, and its Back to default button.
fn tuned_row() -> (adw::ActionRow, gtk::Button) {
    let tuned = adw::ActionRow::builder()
        .title(tr(
            "Values set on the command line replace the recommended ones for DFN3.",
        ))
        .title_lines(0)
        .activatable(false)
        .visible(false)
        .build();
    let restore = gtk::Button::builder()
        .label(tr("Back to default"))
        .valign(gtk::Align::Center)
        .build();
    tuned.add_suffix(&restore);
    (tuned, restore)
}

impl EveryMicrophone {
    pub(super) fn new(client: &Weak<Client>) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Filters of every microphone"))
            .build();
        let switch = gtk::Switch::new();
        group.add(&switch_row(
            &switch,
            &tr("Microphone filters"),
            &tr("Turns the filters of every microphone on or off, their own and echo cancellation included"),
        ));
        let (sound, sound_row) = voice_sound_row();
        let [automatic, always, off] = ECHO_MODES;
        let echo = toggle_group([
            (automatic, tr("Automatic")),
            (always, tr("Always")),
            (off, gettextrs::pgettext("echo cancellation", "Off")),
        ]);
        let (echo_row, outcome) = outcome_row(&echo);
        let voice_gate = VoiceGate::new();
        let (tuned, restore) = tuned_row();
        let chain = Chain::of_every(
            client,
            &[
                tuned.clone().upcast(),
                voice_gate.row.clone().upcast(),
                voice_gate.detection_row.clone().upcast(),
                sound_row.upcast(),
                echo_row.upcast(),
            ],
        );
        for row in &chain.rows {
            group.add(row);
        }
        chain.connect();
        let shared = Rc::new(EveryMicrophone {
            group,
            switch,
            sound,
            echo,
            outcome,
            voice_gate,
            tuned,
            restore,
            chain,
            updating: Cell::new(false),
            client: client.clone(),
        });
        shared.connect();
        shared
    }

    /// What the master switch, the sound of the voice and echo
    /// cancellation write.
    fn connect(self: &Rc<Self>) {
        let shared = Rc::downgrade(self);
        self.switch.connect_active_notify(move |switch| {
            if let Some(shared) = shared.upgrade() {
                let value = if switch.is_active() { "on" } else { "off" };
                shared.write(switch, vec![(SWITCH, value.to_owned())]);
            }
        });
        let shared = Rc::downgrade(self);
        self.sound.connect_active_name_notify(move |sound| {
            if let (Some(shared), Some(name)) = (shared.upgrade(), sound.active_name()) {
                let sets = sound_sets(&name, shared.chain.gains());
                shared.write(sound, sets);
            }
        });
        let shared = Rc::downgrade(self);
        self.echo.connect_active_name_notify(move |echo| {
            if let (Some(shared), Some(mode)) = (shared.upgrade(), echo.active_name()) {
                shared.write(echo, vec![(ECHO, mode.to_string())]);
            }
        });
        let shared = Rc::downgrade(self);
        self.restore.connect_clicked(move |restore| {
            if let Some(shared) = shared.upgrade() {
                let sets = DFN3_RECOMMENDED
                    .iter()
                    .map(|(word, value)| (*word, (*value).to_owned()))
                    .collect();
                shared.write(restore, sets);
            }
        });
        let shared = Rc::downgrade(self);
        self.voice_gate.switch.connect_active_notify(move |switch| {
            if let Some(shared) = shared.upgrade() {
                shared.voice_gate.show_level();
                let value = if switch.is_active() { "on" } else { "off" };
                shared.write(switch, vec![(VOICE_GATE, value.to_owned())]);
            }
        });
        let shared = Rc::downgrade(self);
        self.voice_gate.detection.connect_value_changed(move |_| {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            shared.voice_gate.show_level();
            if !shared.updating.get() {
                let level = shared.voice_gate.sensitivity().to_string();
                drag_chain(&shared.client, &Owner::Every, VOICE_SENSITIVITY, level);
            }
        });
    }

    fn write(&self, widget: &impl IsA<gtk::Widget>, sets: Vec<(&'static str, String)>) {
        if !self.updating.get() {
            send(&self.client, widget, Command::Chain(Owner::Every, sets));
        }
    }

    /// Show the app's filters, who follows them and what the echo
    /// canceller does, as `state` tells.
    pub(super) fn show(&self, state: &State) {
        self.group.set_description(Some(&description(state)));
        let shared = state.shared.as_ref();
        self.chain.show_view(shared.map(|shared| &shared.chain));
        for widget in [
            self.switch.upcast_ref::<gtk::Widget>(),
            self.sound.upcast_ref(),
            self.echo.upcast_ref(),
            self.voice_gate.row.upcast_ref(),
            self.voice_gate.detection_row.upcast_ref(),
        ] {
            widget.set_sensitive(shared.is_some());
        }
        let Some(shared) = shared else {
            return;
        };
        self.updating.set(true);
        self.voice_gate.show(shared);
        self.tuned.set_visible(shared.dfn3_tuned);
        big_gtk_kit::switch::set_active(&self.switch, shared.mic);
        self.sound.set_active_name(Some(voice_sound(&shared.chain)));
        self.echo.set_active_name(Some(&shared.echo));
        self.updating.set(false);
        let note = canceller_note(shared, state.canceller.as_ref());
        self.outcome.set_text(&note);
        self.echo
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Description(&note)]);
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

/// What the echo canceller does now, as `processing.lua` tells in
/// `told`, for the settings `shared`.
fn canceller_note(shared: &SharedView, told: Option<&Hosted>) -> String {
    if !shared.mic {
        return tr("Off while the microphone filters are off");
    }
    let Some(told) = told else {
        return tr("Checking");
    };
    match (told.loaded, told.reason.as_str()) {
        (true, "speakers") => tr("Running: the microphone can hear the speakers"),
        (true, _) => tr("Running now"),
        (false, "headphones") => tr("Off with headphones"),
        (false, "no-microphone") => tr("Not running: no microphone in use"),
        (false, "fault") => tr("Failed: try again on Sound quality"),
        (false, "failed") => tr("Could not start"),
        (false, _) => tr("Not running"),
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

    /// Oracle: the reasons `processing.lua` gives in `canceller`, each with
    /// the owner's words for it.
    #[test]
    fn canceller_note_says_the_outcome() {
        let on = SharedView {
            mic: true,
            ..SharedView::default()
        };
        let told = |loaded, reason: &str| Hosted {
            loaded,
            reason: reason.into(),
            fault: None,
        };
        let rows = [
            (true, "on", "Running now"),
            (
                true,
                "speakers",
                "Running: the microphone can hear the speakers",
            ),
            (false, "headphones", "Off with headphones"),
            (false, "off", "Not running"),
            (false, "no-microphone", "Not running: no microphone in use"),
            (false, "fault", "Failed: try again on Sound quality"),
            (false, "failed", "Could not start"),
        ];
        for (loaded, reason, said) in rows {
            assert_eq!(
                canceller_note(&on, Some(&told(loaded, reason))),
                said,
                "{reason}"
            );
        }
        assert_eq!(canceller_note(&on, None), "Checking");
        assert_eq!(
            canceller_note(&SharedView::default(), Some(&told(true, "on"))),
            "Off while the microphone filters are off"
        );
    }
}
