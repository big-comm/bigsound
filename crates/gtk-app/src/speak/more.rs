//! Speak's More options: the filters after the noise filter on the chain the
//! microphone in use plays (Even out loud and quiet speech, the de-esser), what
//! every microphone shares (when to remove the echo, "Silence when I'm not
//! speaking" with its voice detection, the DFN3 tunings set on the command
//! line, the filters' master switch), and the way to Microphones.
use super::{MicrophoneChain, Writer, echo_off, switch_word};
use crate::choices::choices_factory;
use crate::controls::{Slider, Spec, Unit, slider_row, switch_row};
use crate::devices::chain::amount_row;
use crate::processing::way_row;
use crate::{n, tr};
use bigsound_core::microphone_chains::{
    COMPRESSOR, COMPRESSOR_INTENSITY, DEESSER, DEESSER_INTENSITY, DFN3_RECOMMENDED, ECHO,
    ECHO_MODES, SWITCH, SharedView, VOICE_GATE, VOICE_SENSITIVITY, VOICE_SENSITIVITY_MAX,
};
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// What each [`VOICE_SENSITIVITY`] is called, from 1.
const SENSITIVITIES: [&str; VOICE_SENSITIVITY_MAX as usize] = [
    n("Very sensitive"),
    n("Sensitive"),
    n("Normal"),
    n("Strict"),
    n("Very strict"),
];

/// Silence when I'm not speaking: the noise model's voice gate, with how
/// readily it hears a voice.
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
            &tr("Silence when I'm not speaking"),
            &tr("Mutes leftover noise while you are not talking."),
        );
        let detection = big_gtk_kit::slider::with_range(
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

    /// Show the gate of `shared`, offered while the noise filter of every
    /// microphone is on.
    fn show(&self, shared: Option<&SharedView>) {
        let offered = shared.is_some_and(|shared| shared.chain.denoiser);
        self.row.set_sensitive(offered);
        self.switch.set_sensitive(offered);
        if let Some(shared) = shared {
            let read = (shared.voice_gate, shared.voice_sensitivity);
            if self.shown.replace(Some(read)) != Some(read) {
                big_gtk_kit::switch::set_active(&self.switch, read.0);
                self.detection.set_value(f64::from(read.1));
            }
        }
        self.show_level();
    }
}

/// A filter of the chain after the noise filter: its switch and its
/// intensity, with the words that set them.
struct Filter {
    word: &'static str,
    switch: gtk::Switch,
    amount: Rc<Slider>,
    /// The intensity's row, which rests with the filter off: GtkListBox
    /// moves the focus only into a sensitive row.
    amount_row: adw::PreferencesRow,
}

impl Filter {
    /// The filter `word` called `title` over `subtitle`, its intensity
    /// `amount_word` called `amount_title`; its rows go to `group`.
    fn new(
        (word, title, subtitle): (&'static str, String, String),
        (amount_word, amount_title): (&'static str, String),
        writer: &Weak<Writer>,
        group: &adw::PreferencesGroup,
    ) -> Self {
        let switch = gtk::Switch::new();
        group.add(&switch_row(&switch, &title, &subtitle));
        let mut spec = Spec::new(amount_word, "", "", 0.0, 100.0, 1.0, 1.0, Unit::Percent);
        spec.title = amount_title;
        let writer = writer.clone();
        let amount = Slider::new(spec, gtk::Orientation::Horizontal, false, move |slider| {
            if let Some(writer) = writer.upgrade() {
                writer.drag(amount_word, slider.scale.value().round().to_string());
            }
        });
        let amount_row = amount_row(&amount);
        group.add(&amount_row);
        Filter {
            word,
            switch,
            amount,
            amount_row,
        }
    }

    /// Show it as the chain has it, `on` at `amount`, the slider moving
    /// when the chain is `fresh`.
    fn show(&self, on: bool, (amount, fresh): (u8, bool)) {
        big_gtk_kit::switch::set_active(&self.switch, on);
        let scale = &self.amount.scale;
        if fresh && !crate::mixer::held(scale) {
            scale.set_value(f64::from(amount));
        }
        self.amount_row.set_sensitive(on);
        self.amount.offer(on);
    }
}

/// When to remove the echo: Automatic, Always or Off.
fn echo_row() -> adw::ComboRow {
    let modes = gtk::StringList::new(&[]);
    for mode in ECHO_MODES {
        modes.append(&match mode {
            "auto" => tr("Automatic"),
            "on" => tr("Always"),
            _ => echo_off(),
        });
    }
    // Every mode can be chosen; the factory names each item.
    let choices = Rc::default();
    adw::ComboRow::builder()
        .title(tr("When to remove the echo"))
        .subtitle(tr(
            "Automatic removes it when the microphone can hear the speakers, not with headphones",
        ))
        .model(&modes)
        .factory(&choices_factory(&choices))
        .list_factory(&choices_factory(&choices))
        .build()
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

pub(super) struct More {
    pub(super) page: adw::PreferencesPage,
    /// Even out loud and quiet speech and the de-esser, under whose they are.
    voice: adw::PreferencesGroup,
    compressor: Filter,
    deesser: Filter,
    echo: adw::ComboRow,
    voice_gate: VoiceGate,
    tuned: adw::ActionRow,
    restore: gtk::Button,
    switch: gtk::Switch,
    /// The rows of every microphone's settings, insensitive while unread.
    shared_rows: Vec<gtk::Widget>,
    writer: Rc<Writer>,
}

impl More {
    pub(super) fn new(writer: &Rc<Writer>) -> Rc<Self> {
        let weak = Rc::downgrade(writer);
        let voice = adw::PreferencesGroup::builder().title(tr("Voice")).build();
        let compressor = Filter::new(
            (
                COMPRESSOR,
                tr("Even out loud and quiet speech"),
                tr("Compressor"),
            ),
            (
                COMPRESSOR_INTENSITY,
                tr("How much to even out (compressor)"),
            ),
            &weak,
            &voice,
        );
        let deesser = Filter::new(
            (DEESSER, tr("Soften harsh S sounds"), tr("De-esser")),
            (DEESSER_INTENSITY, tr("How much to soften (de-esser)")),
            &weak,
            &voice,
        );
        let every = adw::PreferencesGroup::builder()
            .title(tr("Every microphone"))
            .build();
        let echo = echo_row();
        let voice_gate = VoiceGate::new();
        let (tuned, restore) = tuned_row();
        let switch = gtk::Switch::new();
        let shared_rows: Vec<gtk::Widget> = vec![
            echo.clone().upcast(),
            voice_gate.row.clone().upcast(),
            voice_gate.detection_row.clone().upcast(),
            tuned.clone().upcast(),
            switch_row(
                &switch,
                &tr("Microphone filters"),
                &tr("Turns the filters of every microphone on or off, their own and echo cancellation included"),
            )
            .upcast(),
        ];
        for row in &shared_rows {
            every.add(row);
        }
        let microphones = adw::PreferencesGroup::new();
        microphones.add(&way_row(
            "microphones",
            Some(&gtk::gio::ThemedIcon::new("audio-input-microphone-symbolic")),
            &tr("Microphones"),
            &tr("Each microphone's volume, connector, volume for your voice and own filters, and the sound that plays, for recording"),
        ));
        let page = adw::PreferencesPage::new();
        page.add(&voice);
        page.add(&every);
        page.add(&microphones);
        let more = Rc::new(More {
            page,
            voice,
            compressor,
            deesser,
            echo,
            voice_gate,
            tuned,
            restore,
            switch,
            shared_rows,
            writer: writer.clone(),
        });
        more.connect();
        more
    }

    fn connect(self: &Rc<Self>) {
        for filter in [&self.compressor, &self.deesser] {
            let (weak, word) = (Rc::downgrade(&self.writer), filter.word);
            filter.switch.connect_active_notify(move |switch| {
                if let Some(writer) = weak.upgrade() {
                    writer.chain(switch, vec![(word, switch_word(switch.is_active()))]);
                }
            });
        }
        let weak = Rc::downgrade(&self.writer);
        self.echo.connect_selected_notify(move |row| {
            let mode = ECHO_MODES.get(row.selected() as usize);
            if let (Some(writer), Some(mode)) = (weak.upgrade(), mode) {
                writer.every(row, vec![(ECHO, (*mode).to_owned())]);
            }
        });
        let weak = Rc::downgrade(&self.writer);
        self.restore.connect_clicked(move |restore| {
            if let Some(writer) = weak.upgrade() {
                let sets = DFN3_RECOMMENDED
                    .iter()
                    .map(|(word, value)| (*word, (*value).to_owned()))
                    .collect();
                writer.every(restore, sets);
            }
        });
        let weak = Rc::downgrade(&self.writer);
        self.switch.connect_active_notify(move |switch| {
            if let Some(writer) = weak.upgrade() {
                writer.every(switch, vec![(SWITCH, switch_word(switch.is_active()))]);
            }
        });
        let weak = Rc::downgrade(self);
        self.voice_gate.switch.connect_active_notify(move |switch| {
            if let Some(more) = weak.upgrade() {
                more.voice_gate.show_level();
                let sets = vec![(VOICE_GATE, switch_word(switch.is_active()))];
                more.writer.every(switch, sets);
            }
        });
        let weak = Rc::downgrade(self);
        self.voice_gate.detection.connect_value_changed(move |_| {
            if let Some(more) = weak.upgrade() {
                more.voice_gate.show_level();
                let level = more.voice_gate.sensitivity().to_string();
                more.writer.drag_every(VOICE_SENSITIVITY, level);
            }
        });
    }

    /// Show the chain the microphone in use, called `device`, plays, and
    /// every microphone's settings, as `state` tells; the sliders move
    /// when the settings are `fresh`.
    pub(super) fn show(
        &self,
        state: &State,
        (chain, fresh): (Option<&MicrophoneChain>, bool),
        device: Option<&str>,
    ) {
        self.voice.set_sensitive(chain.is_some());
        self.voice
            .set_description(Some(&scope(state, chain, device)));
        if let Some(chain) = chain {
            let view = &chain.view;
            self.compressor
                .show(view.compressor, (view.compressor_intensity, fresh));
            self.deesser
                .show(view.deesser, (view.deesser_intensity, fresh));
        }
        let shared = state.shared.as_ref();
        for row in &self.shared_rows {
            row.set_sensitive(shared.is_some());
        }
        self.voice_gate.show(shared);
        let Some(shared) = shared else {
            return;
        };
        self.tuned.set_visible(shared.dfn3_tuned);
        big_gtk_kit::switch::set_active(&self.switch, shared.mic);
        if let Some(mode) = ECHO_MODES.iter().position(|mode| *mode == shared.echo) {
            self.echo
                .set_selected(u32::try_from(mode).unwrap_or_default());
        }
    }
}

/// Whose filters the group changes: those of the microphone in use alone,
/// or every microphone's and who follows them; or why that is not known.
fn scope(state: &State, chain: Option<&MicrophoneChain>, device: Option<&str>) -> String {
    if let Some(error) = state.shared_error.as_ref().or(state.chains_error.as_ref()) {
        return crate::unread_cause(error);
    }
    match (chain, device) {
        (None, _) => tr("Reading the settings"),
        (Some(chain), Some(device)) if chain.view.own => {
            tr("Only for {device}, which has filters of its own").replace("{device}", device)
        }
        (Some(_), _) => followers_said(state),
    }
}

/// How many of the microphones `processing.lua` tells of follow every
/// microphone's filters, and how many have their own.
fn followers(state: &State) -> (usize, usize) {
    let own = state
        .microphones
        .keys()
        .filter(|key| state.chains.get(*key).is_some_and(|view| view.own))
        .count();
    (state.microphones.len() - own, own)
}

/// Who follows every microphone's filters.
fn followers_said(state: &State) -> String {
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
    use bigsound_core::microphone_chains::ChainView;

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
            assert_eq!(followers_said(&state(own)), said, "{own:?}");
        }
    }

    #[test]
    fn description_says_unknown_and_errors() {
        let mut reading = state(&[false]);
        let chain = MicrophoneChain::of(&reading, "mic0");
        assert_eq!(scope(&reading, None, None), "Reading the settings");
        reading.chains_error = Some("broken".into());
        assert_eq!(
            scope(&reading, chain.as_ref(), Some("USB")),
            "Could not read the settings."
        );
        // As core's state_files words a damaged file through the command line.
        reading.shared_error = Some(
            "biglinux-microphone-cli show: error: /home/ana/.config/biglinux-microphone/settings.json \
             cannot be read (EOF while parsing a value at line 1 column 7), so nothing was changed: \
             fix the file or move it away"
                .into(),
        );
        assert_eq!(
            scope(&reading, chain.as_ref(), Some("USB")),
            "settings.json cannot be read, so nothing changed: fix the file or move it away."
        );
    }
}
