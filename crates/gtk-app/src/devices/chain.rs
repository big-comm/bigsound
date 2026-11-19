//! The filters of one microphone in its ⌄ on Entrada: whether it follows
//! the microphone app's settings or has its own, what its graph does now,
//! the noise filter with its quality and intensity, and the gate,
//! high-pass, compressor and equalizer in a group of their own. The
//! microphone app renders and keeps them (see
//! [`bigsound_core::microphone_chains`]); any change gives the microphone
//! its own settings, starting from the app's.
use crate::client::{drag_chain, send, Client, Command};
use crate::controls::{slider_row, switch_row, Slider, Spec, Unit};
use crate::tr;
use bigsound_core::metadata::{Capturing, ORIGINAL_GRAPH};
use bigsound_core::microphone_chains::{
    ChainView, COMPRESSOR, COMPRESSOR_INTENSITY, DENOISER, EQUALIZER, EQUALIZER_BANDS,
    EQUALIZER_BANDS_HZ, EQUALIZER_LIMIT_DB, GATE, GATE_INTENSITY, HIGH_PASS, INTENSITY, MODEL,
};
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// A switch of the chain, with the word that sets it.
struct Toggle {
    word: &'static str,
    switch: gtk::Switch,
}

pub(super) struct Chain {
    /// The rows ⌄ shows of the chain, in order.
    pub(super) rows: Vec<gtk::Widget>,
    state: adw::ActionRow,
    default: gtk::Button,
    /// What the microphone's graph does now, when worth saying.
    live: gtk::Label,
    live_row: gtk::ListBoxRow,
    /// The rows of the controls, insensitive while the chain is unknown.
    controls: Vec<gtk::Widget>,
    quality: adw::ToggleGroup,
    toggles: Vec<Toggle>,
    /// The noise filter's, the gate's and the compressor's intensity.
    amounts: Vec<Rc<Slider>>,
    bands: Vec<Rc<Slider>>,
    /// The microphone's key, while `processing.lua` tells of it.
    key: RefCell<Option<String>>,
    /// The chain shown last: the controls move only when it changes, so a
    /// reading of the graph during a drag leaves the slider where it is.
    shown: RefCell<Option<ChainView>>,
    updating: Cell<bool>,
    client: Weak<Client>,
}

/// A 0 to 100 slider of the chain, `title` translated.
fn percent_spec(word: &'static str, title: &str) -> Spec {
    Spec::new(word, title, "", 0.0, 100.0, 1.0, 1.0, Unit::Percent)
}

/// A row holding `label` alone, for what the graph does now.
fn note_row() -> (gtk::ListBoxRow, gtk::Label) {
    let label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .css_classes(["caption"])
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .child(&label)
        .visible(false)
        .build();
    (row, label)
}

/// Economia or Máxima, as Voz offers them.
fn quality_row() -> (adw::ActionRow, adw::ToggleGroup) {
    let title = tr("Quality");
    let quality = crate::programs::quality_group(&title);
    let row = adw::ActionRow::builder()
        .title(&title)
        .activatable(false)
        .build();
    row.add_suffix(&quality);
    (row, quality)
}

/// Name `expander` after its title: libadwaita names its header, and a
/// screen reader reaches the row itself without one.
fn named(expander: &adw::ExpanderRow) {
    expander
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&expander.title())]);
}

impl Chain {
    pub(super) fn new(client: &Weak<Client>) -> Rc<Self> {
        Rc::new_cyclic(|chain: &Weak<Chain>| {
            let moved = |word: &'static str| {
                let chain = chain.clone();
                move |slider: &Slider| {
                    if let Some(chain) = chain.upgrade() {
                        let value = slider.scale.value().round().to_string();
                        chain.drag(word, value);
                    }
                }
            };
            let slider = |word: &'static str, title: &str| {
                Slider::new(
                    percent_spec(word, title),
                    gtk::Orientation::Horizontal,
                    false,
                    moved(word),
                )
            };
            let toggle = |word| Toggle {
                word,
                switch: gtk::Switch::new(),
            };

            let state = adw::ActionRow::builder()
                .title(tr("Filters of this microphone"))
                .activatable(false)
                .build();
            state.set_subtitle_lines(2);
            let default = gtk::Button::builder()
                .label(tr("Back to default"))
                .valign(gtk::Align::Center)
                .tooltip_text(tr("Follow the Microphone app's settings again"))
                .build();
            state.add_suffix(&default);
            let (live_row, live) = note_row();

            let toggles = vec![
                toggle(DENOISER),
                toggle(GATE),
                toggle(HIGH_PASS),
                toggle(COMPRESSOR),
                toggle(EQUALIZER),
            ];
            let amounts = vec![
                slider(INTENSITY, "Intensity"),
                slider(GATE_INTENSITY, "Gate intensity"),
                slider(COMPRESSOR_INTENSITY, "Compressor intensity"),
            ];
            let bands: Vec<Rc<Slider>> = EQUALIZER_BANDS_HZ
                .iter()
                .map(|hz| {
                    let limit = f64::from(EQUALIZER_LIMIT_DB);
                    let mut spec =
                        Spec::new(EQUALIZER_BANDS, "", "", -limit, limit, 0.5, 1.0, Unit::Db);
                    spec.title = tr("Equalizer, {band}").replace("{band}", &band_name(*hz));
                    let chain = chain.clone();
                    Slider::new(spec, gtk::Orientation::Horizontal, false, move |_| {
                        if let Some(chain) = chain.upgrade() {
                            chain.drag(EQUALIZER_BANDS, chain.gains());
                        }
                    })
                })
                .collect();

            let (quality_row, quality) = quality_row();
            let filter = switch_row(
                &toggles[0].switch,
                &tr("Noise filter"),
                &tr("Takes the noise around your voice out"),
            );
            let amount_row = |amount: &Rc<Slider>| {
                slider_row(
                    &amount.spec.title,
                    "",
                    &amount.value,
                    &amount.scale,
                    Some(&amount.hint),
                )
            };
            let more = adw::ExpanderRow::builder()
                .title(tr("More filters"))
                .subtitle(tr("Gate, high-pass, compressor and equalizer"))
                .build();
            named(&more);
            more.add_row(&switch_row(
                &toggles[1].switch,
                &tr("Noise gate"),
                &tr("Silences the microphone between words"),
            ));
            more.add_row(&amount_row(&amounts[1]));
            more.add_row(&switch_row(
                &toggles[2].switch,
                &tr("High-pass filter"),
                &tr("Cuts rumble and hum below the voice"),
            ));
            more.add_row(&switch_row(
                &toggles[3].switch,
                &tr("Compressor"),
                &tr("Evens out loud and quiet speech"),
            ));
            more.add_row(&amount_row(&amounts[2]));
            more.add_row(&switch_row(
                &toggles[4].switch,
                &tr("Equalizer"),
                &tr("Raises or lowers each band of the voice"),
            ));
            let band_rows = adw::ExpanderRow::builder()
                .title(tr("Equalizer bands"))
                .build();
            named(&band_rows);
            for band in &bands {
                band_rows.add_row(&slider_row(
                    &band.spec.title,
                    "",
                    &band.value,
                    &band.scale,
                    Some(&band.hint),
                ));
            }
            more.add_row(&band_rows);

            let controls: Vec<gtk::Widget> = vec![
                filter.upcast(),
                quality_row.upcast(),
                amount_row(&amounts[0]).upcast(),
                more.upcast(),
            ];
            let mut rows: Vec<gtk::Widget> =
                vec![state.clone().upcast(), live_row.clone().upcast()];
            rows.extend(controls.iter().cloned());
            Chain {
                rows,
                state,
                default,
                live,
                live_row,
                controls,
                quality,
                toggles,
                amounts,
                bands,
                key: RefCell::default(),
                shown: RefCell::default(),
                updating: Cell::new(false),
                client: client.clone(),
            }
        })
    }

    /// What the switches, the quality and Back to default write.
    pub(super) fn connect(self: &Rc<Self>) {
        for toggle in &self.toggles {
            let (chain, word) = (Rc::downgrade(self), toggle.word);
            toggle.switch.connect_active_notify(move |switch| {
                if let Some(chain) = chain.upgrade() {
                    let value = if switch.is_active() { "on" } else { "off" };
                    chain.write(switch, word, value.to_owned());
                }
            });
        }
        let chain = Rc::downgrade(self);
        self.quality.connect_active_name_notify(move |quality| {
            if let (Some(chain), Some(model)) = (chain.upgrade(), quality.active_name()) {
                chain.write(quality, MODEL, model.to_string());
            }
        });
        let chain = Rc::downgrade(self);
        self.default.connect_clicked(move |button| {
            let Some(chain) = chain.upgrade() else {
                return;
            };
            let key = chain.key.borrow().clone();
            if let Some(key) = key {
                send(&chain.client, button, Command::ChainDefault(key));
                chain.state.grab_focus();
            }
        });
    }

    /// The ten gains of the bands, as `mic-eq-bands` takes them.
    fn gains(&self) -> String {
        let gains: Vec<String> = self
            .bands
            .iter()
            .map(|band| format!("{}", band.spec.snap(band.scale.value())))
            .collect();
        gains.join(",")
    }

    /// A slider of the chain moved to `value`.
    fn drag(&self, word: &'static str, value: String) {
        if self.updating.get() {
            return;
        }
        if let Some(key) = self.key.borrow().as_deref() {
            drag_chain(&self.client, key, word, value);
        }
    }

    /// A switch or the quality of the chain changed to `value`.
    fn write(&self, widget: &impl IsA<gtk::Widget>, word: &'static str, value: String) {
        if self.updating.get() {
            return;
        }
        if let Some(key) = self.key.borrow().clone() {
            send(
                &self.client,
                widget,
                Command::Chain(key, vec![(word, value)]),
            );
        }
    }

    /// Show the chain of the microphone `name`, called `device`, as `state`
    /// tells of it.
    pub(super) fn show(&self, name: &str, device: &str, state: &State) {
        let told = Capturing::of(&state.microphones, name);
        let key = told.map(|(key, _)| key.clone());
        let view = key.as_ref().and_then(|key| state.chains.get(key)).cloned();
        self.state.upcast_ref::<gtk::Widget>().update_property(&[
            gtk::accessible::Property::Label(
                &tr("Filters of {device}").replace("{device}", device),
            ),
        ]);
        // GTK names a button after its label by a relation that outranks
        // the button's own name.
        self.default
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.default
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Back to the default of {target}").replace("{target}", device),
            )]);
        let subtitle = match (&key, &view, &state.chains_error) {
            (None, _, _) => tr("BigSound's filters do not reach this microphone"),
            (Some(_), _, Some(error)) => {
                tr("Could not read the settings: {error}").replace("{error}", error)
            }
            (Some(_), None, None) => tr("Reading the settings"),
            (Some(_), Some(view), None) if view.own => tr("This microphone's own settings"),
            (Some(_), Some(_), None) => tr("Follows the Microphone app's settings"),
        };
        self.state.set_subtitle(&subtitle);
        self.default
            .set_visible(view.as_ref().is_some_and(|view| view.own));
        let live = told.and_then(|(_, told)| live_note(told));
        self.live_row.set_visible(live.is_some());
        self.live.set_text(live.as_deref().unwrap_or_default());
        self.live_row.upcast_ref::<gtk::Widget>().update_property(&[
            gtk::accessible::Property::Label(live.as_deref().unwrap_or_default()),
        ]);
        for row in &self.controls {
            row.set_visible(key.is_some());
            row.set_sensitive(view.is_some());
        }
        self.key.replace(key);
        if let Some(view) = view {
            self.show_view(view);
        }
    }

    /// Move the controls to `view` when it differs from the one shown.
    fn show_view(&self, view: ChainView) {
        if self.shown.borrow().as_ref() == Some(&view) {
            return;
        }
        self.updating.set(true);
        let on = [
            view.denoiser,
            view.gate,
            view.hpf,
            view.compressor,
            view.mic_equalizer,
        ];
        for (toggle, on) in self.toggles.iter().zip(on) {
            big_gtk_kit::switch::set_active(&toggle.switch, on);
        }
        let amounts = [
            view.mic_intensity,
            view.gate_intensity,
            view.compressor_intensity,
        ];
        for (amount, value) in self.amounts.iter().zip(amounts) {
            amount.scale.set_value(f64::from(value));
        }
        for (band, gain) in self.bands.iter().zip(&view.mic_eq_bands) {
            band.scale.set_value(f64::from(*gain));
        }
        self.quality.set_active_name(Some(&view.model));
        self.updating.set(false);
        self.shown.replace(Some(view));
    }
}

/// A band's center as its slider names it: "31 Hz", "1 kHz".
fn band_name(hz: u32) -> String {
    if hz >= 1000 {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{hz} Hz")
    }
}

/// What the microphone's graph does now, when it is not simply its
/// filters: a fault keeps them out, the echo canceller runs them, or it
/// records without them.
fn live_note(told: &Capturing) -> Option<String> {
    if let Some(fault) = &told.fault {
        return Some(crate::running::microphone_fault(fault));
    }
    if told.canceller {
        return Some(tr("The filters run after echo cancellation"));
    }
    (told.graph == ORIGINAL_GRAPH).then(|| tr("Records without filters"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oracle: the owner's words for each state the script tells.
    #[test]
    fn live_note_says_the_graph() {
        let told = |graph: &str, fault: Option<&str>, canceller| Capturing {
            graph: graph.into(),
            model: None,
            fault: fault.map(str::to_owned),
            canceller,
        };
        assert_eq!(live_note(&told("voice", None, false)), None);
        assert_eq!(
            live_note(&told("voice", None, true)).as_deref(),
            Some("The filters run after echo cancellation")
        );
        assert_eq!(
            live_note(&told("original", None, false)).as_deref(),
            Some("Records without filters")
        );
        assert!(
            live_note(&told("original", Some("dpdfnet_native_48hr"), false))
                .is_some_and(|note| note.starts_with("Noise filter failed"))
        );
    }

    #[test]
    fn band_names_read_in_hz_and_khz() {
        let names: Vec<String> = EQUALIZER_BANDS_HZ.iter().map(|hz| band_name(*hz)).collect();
        assert_eq!(names[0], "31 Hz");
        assert_eq!(names[5], "1 kHz");
        assert_eq!(names[9], "16 kHz");
    }
}
