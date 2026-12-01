//! The filters of one microphone's chain, in its ⌄ on Microphones: the
//! noise filter with its quality and intensity, Only my voice, and the
//! compressor, de-esser and equalizer in a group of their own, under a
//! heading that says whether it follows the microphone app's settings or
//! has its own, and what its graph does now; any change gives it its own,
//! starting from the app's. Speak shows the chain of the microphone in use
//! (see [`crate::speak`]). The microphone app renders and keeps them (see
//! [`bigsound_core::microphone_chains`]).
use crate::client::{Client, Command, drag_chain, send};
use crate::controls::{Slider, Spec, Unit, slider_row, switch_row, titled_row};
use crate::speak::voice_print;
use crate::tr;
use bigsound_audio::GlobalId;
use bigsound_core::metadata::{Capturing, ORIGINAL_GRAPH};
use bigsound_core::microphone_chains::{
    COMPRESSOR, COMPRESSOR_INTENSITY, ChainView, DEESSER, DEESSER_INTENSITY, DENOISER, EQUALIZER,
    EQUALIZER_BANDS, EQUALIZER_BANDS_HZ, EQUALIZER_LIMIT_DB, INTENSITY, MODEL, ONLY_MY_VOICE,
    Owner,
};
use bigsound_core::state::State;
use gtk::glib;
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

/// The rows over a microphone's own chain: whose settings it plays, with
/// Back to default, and what its graph does now.
struct Heading {
    state: adw::ActionRow,
    default: gtk::Button,
    live: gtk::Label,
    live_row: gtk::ListBoxRow,
}

pub(super) struct Chain {
    /// The rows of a microphone's ⌄, in order: its heading, then the
    /// controls.
    pub(super) rows: Vec<gtk::Widget>,
    heading: Heading,
    /// The rows of the controls, insensitive while the chain is unknown.
    controls: Vec<gtk::Widget>,
    quality: adw::ToggleGroup,
    toggles: Vec<Toggle>,
    /// Only my voice's row, which says why it cannot be chosen.
    voice_row: adw::ActionRow,
    /// Whether this computer can use Only my voice, once asked.
    asked: Rc<voice_print::Asked>,
    /// The rows that rest while their filter, by its index in `toggles`, is
    /// off: the noise filter's quality and intensity, the compressor's and
    /// the de-esser's amounts. A whole row rests, as GtkListBox moves the
    /// focus only into a sensitive one.
    resting: Vec<(gtk::Widget, usize)>,
    /// Whether the chain is known, so its controls can be used.
    known: Cell<bool>,
    /// The noise filter's, the compressor's and the de-esser's intensity.
    amounts: Vec<Rc<Slider>>,
    bands: Vec<Rc<Slider>>,
    /// The microphone's key while `processing.lua` tells of it.
    owner: RefCell<Option<Owner>>,
    /// The microphone: its node and `node.name`.
    microphone: RefCell<Option<(GlobalId, String)>>,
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

/// Light or High quality under their title.
fn quality_row() -> (adw::PreferencesRow, adw::ToggleGroup) {
    let title = tr("Quality");
    let quality = crate::programs::quality_group(&title);
    quality.set_halign(gtk::Align::Start);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["slider-row"])
        .build();
    body.append(&gtk::Label::builder().label(&title).xalign(0.0).build());
    body.append(&quality);
    quality.set_margin_bottom(8);
    (titled_row(&title, &body), quality)
}

/// What Only my voice's row says while it can be chosen.
fn voice_about() -> String {
    tr("Keeps only your voice: other voices near you and the TV are removed.")
}

/// Name `expander` after its title: libadwaita names its header, and a
/// screen reader reaches the row itself without one.
fn named(expander: &adw::ExpanderRow) {
    expander
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&expander.title())]);
}

impl Heading {
    fn new() -> Self {
        let state = adw::ActionRow::builder()
            .title(tr("Filters of this microphone"))
            .activatable(false)
            .build();
        state.set_subtitle_lines(2);
        let default = gtk::Button::builder()
            .label(tr("Back to default"))
            .valign(gtk::Align::Center)
            .tooltip_text(tr("Follow the filters of every microphone again"))
            .build();
        state.add_suffix(&default);
        let (live_row, live) = note_row();
        Heading {
            state,
            default,
            live,
            live_row,
        }
    }
}

/// The intensities of the noise filter, the compressor and the de-esser,
/// then the equalizer's bands, each dragging the chain `chain`.
fn sliders(chain: &Weak<Chain>) -> (Vec<Rc<Slider>>, Vec<Rc<Slider>>) {
    let slider = |word: &'static str, title: &str| {
        let chain = chain.clone();
        Slider::new(
            percent_spec(word, title),
            gtk::Orientation::Horizontal,
            false,
            move |slider: &Slider| {
                if let Some(chain) = chain.upgrade() {
                    chain.drag(word, slider.scale.value().round().to_string());
                }
            },
        )
    };
    let amounts = vec![
        slider(INTENSITY, "Intensity"),
        slider(COMPRESSOR_INTENSITY, "How much to even out (compressor)"),
        slider(DEESSER_INTENSITY, "How much to soften (de-esser)"),
    ];
    let bands = band_sliders(|| {
        let chain = chain.clone();
        move |_: &Slider| {
            if let Some(chain) = chain.upgrade() {
                chain.drag(EQUALIZER_BANDS, gains(&chain.bands));
            }
        }
    });
    (amounts, bands)
}

/// A slider per band of the equalizer, each running a closure `moved`
/// makes for it.
pub(crate) fn band_sliders<F: Fn(&Slider) + 'static>(moved: impl Fn() -> F) -> Vec<Rc<Slider>> {
    let limit = f64::from(EQUALIZER_LIMIT_DB);
    EQUALIZER_BANDS_HZ
        .iter()
        .map(|hz| {
            let mut spec = Spec::new(EQUALIZER_BANDS, "", "", -limit, limit, 0.5, 1.0, Unit::Db);
            spec.title = tr("Equalizer, {band}").replace("{band}", &band_name(*hz));
            Slider::new(spec, gtk::Orientation::Horizontal, false, moved())
        })
        .collect()
}

/// The gains of `bands`, as `mic-eq-bands` takes them.
pub(crate) fn gains(bands: &[Rc<Slider>]) -> String {
    let gains: Vec<String> = bands
        .iter()
        .map(|band| format!("{}", band.spec.snap(band.scale.value())))
        .collect();
    gains.join(",")
}

/// The row of `slider`, its title over it.
pub(crate) fn amount_row(slider: &Rc<Slider>) -> adw::PreferencesRow {
    slider_row(
        &slider.spec.title,
        "",
        &slider.value,
        &slider.scale,
        Some(&slider.hint),
    )
}

/// More filters: the compressor, the de-esser and the equalizer with its
/// bands, behind one row.
fn more_filters(
    toggles: &[Toggle],
    [compressor, deesser]: [&adw::PreferencesRow; 2],
    bands: &[Rc<Slider>],
) -> adw::ExpanderRow {
    let more = adw::ExpanderRow::builder()
        .title(tr("More filters"))
        .subtitle(tr("Even out speech, soften harsh S sounds and equalizer"))
        .build();
    named(&more);
    let switch = |toggle: &Toggle, title: &str, subtitle: &str| {
        switch_row(&toggle.switch, &tr(title), &tr(subtitle))
    };
    more.add_row(&switch(
        &toggles[1],
        "Even out loud and quiet speech",
        "Compressor",
    ));
    more.add_row(compressor);
    more.add_row(&switch(&toggles[2], "Soften harsh S sounds", "De-esser"));
    more.add_row(deesser);
    more.add_row(&switch(
        &toggles[3],
        "Equalizer",
        "Raises or lowers each band of the voice",
    ));
    let band_rows = adw::ExpanderRow::builder()
        .title(tr("Adjust equalizer"))
        .build();
    named(&band_rows);
    for band in bands {
        band_rows.add_row(&amount_row(band));
    }
    more.add_row(&band_rows);
    more
}

impl Chain {
    /// The chain of one microphone, under its heading.
    pub(super) fn of_microphone(client: &Weak<Client>) -> Rc<Self> {
        let heading = Heading::new();
        Rc::new_cyclic(|chain: &Weak<Chain>| {
            let toggles: Vec<Toggle> = [DENOISER, COMPRESSOR, DEESSER, EQUALIZER, ONLY_MY_VOICE]
                .into_iter()
                .map(|word| Toggle {
                    word,
                    switch: gtk::Switch::new(),
                })
                .collect();
            let (amounts, bands) = sliders(chain);
            let (quality_row, quality) = quality_row();
            let filter = switch_row(
                &toggles[0].switch,
                &tr("Noise filter"),
                &tr("Takes the noise around your voice out"),
            );
            // Without the experimental tag: the ⌄'s indent leaves no room
            // for it in a narrow window.
            let voice_row = switch_row(&toggles[4].switch, &tr("Only my voice"), &voice_about());
            let [intensity, compressor, deesser] =
                [0, 1, 2].map(|amount| amount_row(&amounts[amount]));
            let more = more_filters(&toggles, [&compressor, &deesser], &bands);
            let resting = vec![
                (quality_row.clone().upcast(), 0),
                (intensity.clone().upcast(), 0),
                (compressor.upcast(), 1),
                (deesser.upcast(), 2),
            ];
            let controls: Vec<gtk::Widget> = vec![
                filter.upcast(),
                quality_row.upcast(),
                intensity.upcast(),
                voice_row.clone().upcast(),
                more.upcast(),
            ];
            let mut rows: Vec<gtk::Widget> = vec![
                heading.state.clone().upcast(),
                heading.live_row.clone().upcast(),
            ];
            rows.extend(controls.iter().cloned());
            Chain {
                rows,
                heading,
                controls,
                quality,
                toggles,
                voice_row,
                asked: Rc::default(),
                resting,
                known: Cell::new(false),
                amounts,
                bands,
                owner: RefCell::new(None),
                microphone: RefCell::default(),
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
                let Some(chain) = chain.upgrade() else {
                    return;
                };
                if word == ONLY_MY_VOICE && switch.is_active() && !chain.updating.get() {
                    chain.choose_voxlock(switch);
                } else {
                    let value = if switch.is_active() { "on" } else { "off" };
                    chain.write(switch, word, value.to_owned());
                }
                chain.offer();
            });
        }
        let chain = Rc::downgrade(self);
        self.voice_row.connect_map(move |_| {
            if let Some(chain) = chain.upgrade() {
                chain.check();
            }
        });
        let chain = Rc::downgrade(self);
        self.quality.connect_active_name_notify(move |quality| {
            if let (Some(chain), Some(model)) = (chain.upgrade(), quality.active_name()) {
                chain.write(quality, MODEL, model.to_string());
            }
        });
        let chain = Rc::downgrade(self);
        self.heading.default.connect_clicked(move |button| {
            let Some(chain) = chain.upgrade() else {
                return;
            };
            let owner = chain.owner.borrow().clone();
            if let Some(Owner::Microphone(key)) = owner {
                send(&chain.client, button, Command::ChainDefault(key));
                chain.heading.state.grab_focus();
            }
        });
    }

    /// Ask whether this computer can use Only my voice, unless that is
    /// being asked already.
    fn check(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.asked.ask(move || {
            if let Some(chain) = weak.upgrade() {
                chain.offer();
            }
        });
    }

    /// The controls usable as the switches stand, from their click on, as
    /// Speak offers them: the noise filter's quality and intensity, each
    /// amount with its filter, and Only my voice while this computer can
    /// use it, else its row says why.
    fn offer(&self) {
        let on = |filter: usize| self.known.get() && self.toggles[filter].switch.is_active();
        for (row, filter) in &self.resting {
            row.set_sensitive(on(*filter));
        }
        // AT-SPI tells a control's own sensitivity, not its row's.
        self.quality.set_sensitive(on(0));
        for (amount, filter) in self.amounts.iter().zip([0, 1, 2]) {
            amount.offer(on(filter));
        }
        let voice = &self.toggles[4].switch;
        let standing = self.asked.standing.borrow();
        voice.set_sensitive(voice_print::offered(standing.as_ref(), voice.is_active()));
        let reason = standing.as_ref().and_then(voice_print::unavailable);
        self.voice_row.set_subtitle(
            &reason
                .as_deref()
                .map_or_else(voice_about, voice_print::unavailable_line),
        );
    }

    /// The person turned Only my voice on with `switch`: it stays off until
    /// this computer and a recorded voice let it be written.
    fn choose_voxlock(self: &Rc<Self>, switch: &gtk::Switch) {
        // Turned back off once this change of the switch has run its course:
        // GtkSwitch reports the state it was turning to after its handlers.
        let weak = Rc::downgrade(self);
        let turned = switch.downgrade();
        glib::idle_add_local_once(move || {
            if let (Some(chain), Some(switch)) = (weak.upgrade(), turned.upgrade()) {
                chain.updating.set(true);
                big_gtk_kit::switch::set_active(&switch, false);
                chain.updating.set(false);
            }
        });
        let (Some(microphone), Some(owner)) = (
            self.microphone.borrow().clone(),
            self.owner.borrow().clone(),
        ) else {
            return;
        };
        let (client, widget) = (self.client.clone(), switch.downgrade());
        let use_it = Rc::new(move || {
            if let Some(widget) = widget.upgrade() {
                let sets = vec![(ONLY_MY_VOICE, "on".to_owned())];
                send(&client, &widget, Command::Chain(owner.clone(), sets));
            }
        });
        let choice = voice_print::Choice {
            microphone,
            use_it,
            told: Rc::new(|_: &_| {}),
        };
        voice_print::choose(switch, choice);
    }

    /// A slider of the chain moved to `value`.
    fn drag(&self, word: &'static str, value: String) {
        if self.updating.get() {
            return;
        }
        if let Some(owner) = self.owner.borrow().as_ref() {
            drag_chain(&self.client, owner, word, value);
        }
    }

    /// A switch or the quality of the chain changed to `value`.
    fn write(&self, widget: &impl IsA<gtk::Widget>, word: &'static str, value: String) {
        if self.updating.get() {
            return;
        }
        if let Some(owner) = self.owner.borrow().clone() {
            send(
                &self.client,
                widget,
                Command::Chain(owner, vec![(word, value)]),
            );
        }
    }

    /// Show the chain of the microphone `node`, whose `node.name` is
    /// `name`, called `device`, as `state` tells of it.
    pub(super) fn show(&self, (node, name): (GlobalId, &str), device: &str, state: &State) {
        self.microphone.replace(Some((node, name.to_owned())));
        let heading = &self.heading;
        let told = Capturing::of(&state.microphones, name);
        let key = told.map(|(key, _)| key.clone());
        let view = key.as_ref().and_then(|key| state.chains.get(key)).cloned();
        heading.state.upcast_ref::<gtk::Widget>().update_property(&[
            gtk::accessible::Property::Label(
                &tr("Filters of {device}").replace("{device}", device),
            ),
        ]);
        // GTK names a button after its label by a relation that outranks
        // the button's own name.
        heading
            .default
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        heading
            .default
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
            (Some(_), Some(_), None) => tr("Follows the filters of every microphone"),
        };
        heading.state.set_subtitle(&subtitle);
        heading
            .default
            .set_visible(view.as_ref().is_some_and(|view| view.own));
        let live = told.and_then(|(_, told)| live_note(told));
        heading.live_row.set_visible(live.is_some());
        heading.live.set_text(live.as_deref().unwrap_or_default());
        heading
            .live_row
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(
                live.as_deref().unwrap_or_default(),
            )]);
        for row in &self.controls {
            row.set_visible(key.is_some());
        }
        self.owner.replace(key.map(Owner::Microphone));
        self.show_view(view.as_ref());
    }

    /// Show `view`, the chain read last; `None` while it is unknown.
    fn show_view(&self, view: Option<&ChainView>) {
        self.known.set(view.is_some());
        for row in &self.controls {
            row.set_sensitive(view.is_some());
        }
        self.offer();
        let Some(view) = view else {
            return;
        };
        let on = [
            view.denoiser,
            view.compressor,
            view.deesser,
            view.mic_equalizer,
            view.only_my_voice,
        ];
        // A switch or the quality the person moved, in a write the files
        // refused, differs from the view though the view is the one shown.
        let held = self
            .toggles
            .iter()
            .zip(on)
            .all(|(toggle, on)| toggle.switch.is_active() == on)
            && self.quality.active_name().as_deref() == Some(view.model.as_str());
        if held && self.shown.borrow().as_ref() == Some(view) {
            return;
        }
        self.updating.set(true);
        for (toggle, on) in self.toggles.iter().zip(on) {
            big_gtk_kit::switch::set_active(&toggle.switch, on);
        }
        let amounts = [
            view.mic_intensity,
            view.compressor_intensity,
            view.deesser_intensity,
        ];
        for (amount, value) in self.amounts.iter().zip(amounts) {
            amount.scale.set_value(f64::from(value));
        }
        for (band, gain) in self.bands.iter().zip(&view.mic_eq_bands) {
            band.scale.set_value(f64::from(*gain));
        }
        self.quality.set_active_name(Some(&view.model));
        self.updating.set(false);
        self.offer();
        self.shown.replace(Some(view.clone()));
    }
}

/// A band's center as its slider names it: "31 Hz", "1 kHz".
pub(crate) fn band_name(hz: u32) -> String {
    if hz >= 1000 {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{hz} Hz")
    }
}

/// What the microphone's graph does now, when it is not simply its
/// filters: a fault keeps them out, the echo canceler runs them, or it
/// records without them.
fn live_note(told: &Capturing) -> Option<String> {
    if let Some(fault) = &told.fault {
        return Some(crate::running::microphone_fault(fault));
    }
    if told.canceler {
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
        let told = |graph: &str, fault: Option<&str>, canceler| Capturing {
            fallback: None,
            graph: graph.into(),
            model: None,
            fault: fault.map(str::to_owned),
            canceler,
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
                .is_some_and(|note| note.starts_with("Noise filter stopped working"))
        );
    }

    #[test]
    fn band_names_switch_to_khz() {
        let names: Vec<String> = EQUALIZER_BANDS_HZ.iter().map(|hz| band_name(*hz)).collect();
        assert_eq!(names[0], "31 Hz");
        assert_eq!(names[5], "1 kHz");
        assert_eq!(names[9], "16 kHz");
    }
}
