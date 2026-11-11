//! The controls that set the audio chain: the table of parameters, the rows
//! that show them, and the state reaching every copy of a row.
use crate::client::{send, Client};
use crate::daemon::{Command, State};
use crate::tr;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub const HRTF_MODE: &str = "bighrtf:mode";

/// Names of the `bighrtf:mode` values 0, 1 and 2.
pub fn hrtf_modes() -> [String; 3] {
    [tr("Off"), tr("Natural"), tr("Intense")]
}

/// Controls shown as an on/off switch.
const SWITCHES: &[&str] = &["bigbass:cut_dry_lows", "bigloud:limiter"];

/// Spec for one slider row. `title` and `subtitle` are translatable strings
/// owned at runtime (gettext returns String) so locale changes apply
/// without recompiling. `param` is the canonical D-Bus parameter name and
/// stays English — it's an identifier, not a label.
#[derive(Clone)]
pub struct SliderSpec {
    pub title: String,
    pub subtitle: String,
    pub param: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub digits: i32,
    pub default: f64,
}

pub fn factor_text(value: f64) -> String {
    format!("{value:.2}").replace('.', &gettextrs::pgettext("decimal separator", "."))
}

pub fn decibel_text(value: f64) -> String {
    let text = if value.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("{value:+.1} dB")
    };
    text.replace('.', &gettextrs::pgettext("decimal separator", "."))
}

pub fn percent_text(value: f64) -> String {
    format!("{:.0}%", value * 100.0)
}

/// How a parameter's value reads next to its control.
pub fn value_text(spec: &SliderSpec, value: f64) -> String {
    match spec.param {
        "bigspace:width" => format!("{}×", factor_text(value)),
        "bigloud:release_ms" => format!("{value:.0} ms"),
        "bigbass:loudness_db" => decibel_text(value),
        param if param.starts_with("bigeq:") => decibel_text(value),
        _ if spec.min == 0.0 && spec.max == 1.0 => percent_text(value),
        _ => {
            let digits = usize::try_from(spec.digits).unwrap_or(0);
            format!("{value:.digits$}").replace('.', &gettextrs::pgettext("decimal separator", "."))
        }
    }
}

/// A row with `title` and the `value` label on one line, `subtitle` under
/// them and `scale` across the row, so the row fits a narrow window.
pub fn slider_row(
    title: &str,
    subtitle: &str,
    value: &gtk::Label,
    scale: &gtk::Scale,
) -> adw::PreferencesRow {
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();
    value.set_xalign(1.0);
    value.add_css_class("control-value");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    header.append(&heading);
    header.append(value);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["slider-row"])
        .build();
    body.append(&header);
    body.append(
        &gtk::Label::builder()
            .label(subtitle)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    body.append(scale);
    adw::PreferencesRow::builder()
        .title(title)
        .activatable(false)
        .child(&body)
        .build()
}

#[derive(Clone)]
enum Control {
    Scale(gtk::Scale),
    Switch(gtk::Switch),
    Choice(adw::ComboRow),
}

/// Every widget that sets a parameter. One parameter can have several, on
/// different pages; a state from the daemon reaches all of them.
pub struct Controls {
    specs: Vec<SliderSpec>,
    widgets: RefCell<Vec<(Control, &'static str)>>,
    /// The groups atop each control page that name the active profile.
    contexts: RefCell<Vec<adw::PreferencesGroup>>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl Controls {
    pub fn new(client: Weak<Client>, updating: Rc<Cell<bool>>) -> Rc<Self> {
        Rc::new(Controls {
            specs: slider_specs(),
            widgets: RefCell::new(Vec::new()),
            contexts: RefCell::new(Vec::new()),
            client,
            updating,
        })
    }

    pub fn specs(&self) -> &[SliderSpec] {
        &self.specs
    }

    pub fn spec(&self, param: &str) -> &SliderSpec {
        self.specs
            .iter()
            .find(|spec| spec.param == param)
            .expect("a parameter of the control table")
    }

    /// A row setting `spec.param`, shown with `spec`'s title and subtitle.
    pub fn row(&self, spec: &SliderSpec) -> gtk::Widget {
        if spec.param == HRTF_MODE {
            self.choice_row(spec).upcast()
        } else if SWITCHES.contains(&spec.param) {
            self.switch_row(spec).upcast()
        } else {
            self.slider_row(spec).upcast()
        }
    }

    fn choice_row(&self, spec: &SliderSpec) -> adw::ComboRow {
        let modes = hrtf_modes();
        let names: Vec<&str> = modes.iter().map(String::as_str).collect();
        let choice = adw::ComboRow::builder()
            .title(&spec.title)
            .subtitle(&spec.subtitle)
            .model(&gtk::StringList::new(&names))
            .build();
        choice.set_subtitle_lines(2);
        let client = self.client.clone();
        let updating = self.updating.clone();
        choice.connect_selected_notify(move |choice| {
            if !updating.get() && choice.selected() < 3 {
                send(
                    &client,
                    choice,
                    Command::Set(HRTF_MODE, choice.selected().into()),
                );
            }
        });
        self.widgets
            .borrow_mut()
            .push((Control::Choice(choice.clone()), spec.param));
        choice
    }

    fn switch_row(&self, spec: &SliderSpec) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(&spec.title)
            .subtitle(&spec.subtitle)
            .build();
        row.set_title_lines(1);
        row.set_subtitle_lines(2);
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        switch.update_property(&[gtk::accessible::Property::Label(&spec.title)]);
        let client = self.client.clone();
        let updating = self.updating.clone();
        let param = spec.param;
        switch.connect_active_notify(move |switch| {
            if !updating.get() {
                send(
                    &client,
                    switch,
                    Command::Set(param, if switch.is_active() { 1.0 } else { 0.0 }),
                );
            }
        });
        self.widgets
            .borrow_mut()
            .push((Control::Switch(switch.clone()), spec.param));
        row.add_suffix(&switch);
        row.set_activatable_widget(Some(&switch));
        row
    }

    fn slider_row(&self, spec: &SliderSpec) -> adw::PreferencesRow {
        let value = gtk::Label::new(None);
        let scale = self.scale(spec, gtk::Orientation::Horizontal, &value);
        slider_row(&spec.title, &spec.subtitle, &value, &scale)
    }

    /// A scale for `spec` that writes its value, as text, into `value`.
    fn scale(
        &self,
        spec: &SliderSpec,
        orientation: gtk::Orientation,
        value: &gtk::Label,
    ) -> gtk::Scale {
        let scale = gtk::Scale::with_range(orientation, spec.min, spec.max, spec.step);
        scale.set_digits(spec.digits);
        scale.set_draw_value(false);
        scale.update_property(&[
            gtk::accessible::Property::Label(&spec.title),
            gtk::accessible::Property::Description(&spec.subtitle),
        ]);
        scale.set_value(spec.default);
        value.set_text(&value_text(spec, spec.default));
        let client = self.client.clone();
        let updating = self.updating.clone();
        let label = value.clone();
        let shown = spec.clone();
        scale.connect_value_changed(move |scale| {
            label.set_text(&value_text(&shown, scale.value()));
            if !updating.get() {
                send(&client, scale, Command::Set(shown.param, scale.value()));
            }
        });
        self.widgets
            .borrow_mut()
            .push((Control::Scale(scale.clone()), spec.param));
        scale
    }

    /// A page of `groups`: a title and the parameter prefix of its rows,
    /// under a note naming the active profile.
    pub fn page(&self, groups: &[(&str, &str)]) -> adw::PreferencesPage {
        let page = self.context_page();
        for (title, prefix) in groups {
            let group = adw::PreferencesGroup::builder().title(*title).build();
            for spec in self.specs.iter().filter(|s| s.param.starts_with(prefix)) {
                group.add(&self.row(spec));
            }
            page.add(&group);
        }
        page
    }

    /// The six bands side by side, low to high, as an equalizer draws them.
    pub fn equalizer_page(&self) -> adw::PreferencesPage {
        let page = self.context_page();
        let group = adw::PreferencesGroup::builder()
            .description(tr(
                "100 Hz and 12 kHz are shelves: they change everything below and above them.",
            ))
            .build();
        let bands = gtk::Box::builder()
            .homogeneous(true)
            .spacing(4)
            .css_classes(["card", "eq-bands"])
            .build();
        for spec in self.specs.iter().filter(|s| s.param.starts_with("bigeq:")) {
            let value = gtk::Label::builder()
                .css_classes(["control-value", "caption"])
                .build();
            let scale = self.scale(spec, gtk::Orientation::Vertical, &value);
            // Up raises the gain; no fill, as the gain starts at 0 dB mid-slider.
            scale.set_inverted(true);
            scale.set_has_origin(false);
            scale.set_halign(gtk::Align::Center);
            scale.set_height_request(200);
            scale.set_tooltip_text(Some(&spec.subtitle));
            let title = gtk::Label::builder()
                .label(&spec.title)
                .css_classes(["caption-heading"])
                .build();
            let band = gtk::Box::new(gtk::Orientation::Vertical, 6);
            band.append(&value);
            band.append(&scale);
            band.append(&title);
            bands.append(&band);
        }
        group.add(&bands);
        page.add(&group);
        page
    }

    fn context_page(&self) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        let context = adw::PreferencesGroup::new();
        page.add(&context);
        self.contexts.borrow_mut().push(context);
        page
    }

    /// Show `state`; called with the shared `updating` flag set.
    pub fn sync(&self, state: &State, profile: &str) {
        let description = if state.profile_modified {
            tr("Active profile: {profile}, adjusted. Changes are applied live.")
        } else {
            tr("Active profile: {profile}. Changes are applied live.")
        }
        .replace("{profile}", &tr(profile));
        for context in self.contexts.borrow().iter() {
            context.set_description(Some(&description));
        }
        for (widget, param) in self.widgets.borrow().iter() {
            if let Some(value) = state.parameters.get(*param) {
                match widget {
                    Control::Scale(scale) => scale.set_value(*value),
                    Control::Switch(switch) => {
                        big_gtk_kit::switch::set_active(switch, *value > 0.5)
                    }
                    Control::Choice(choice) => choice.set_selected(*value as u32),
                }
            }
        }
    }
}

pub fn slider_specs() -> Vec<SliderSpec> {
    let spec = |title: &str, subtitle: &str, param, min, max, step, digits, default| SliderSpec {
        title: tr(title),
        subtitle: tr(subtitle),
        param,
        min,
        max,
        step,
        digits,
        default,
    };
    vec![
        spec(
            "Bass",
            "Bass enhancement make-up gain, in dB",
            "bigbass:loudness_db",
            -12.0,
            12.0,
            0.5,
            1,
            2.5,
        ),
        spec(
            "Bass Frequency (Hz)",
            "Frequency used to synthesise bass harmonics",
            "bigbass:target_freq",
            40.0,
            300.0,
            5.0,
            0,
            90.0,
        ),
        spec(
            "Bass Drive",
            "Nonlinear harmonic generation strength",
            "bigbass:drive",
            0.0,
            1.0,
            0.05,
            2,
            0.45,
        ),
        spec(
            "Bass Mix",
            "Amount of synthesised bass added to the original",
            "bigbass:mix",
            0.0,
            1.0,
            0.05,
            2,
            0.35,
        ),
        spec(
            "Filter Original Bass",
            "Remove lows from the original signal before adding harmonics",
            "bigbass:cut_dry_lows",
            0.0,
            1.0,
            1.0,
            0,
            0.0,
        ),
        spec(
            "Clarity",
            "Amount of treble enhancement",
            "bigclarity:mix",
            0.0,
            1.0,
            0.05,
            2,
            0.2,
        ),
        spec(
            "Clarity Frequency (Hz)",
            "Frequency region used by the treble exciter",
            "bigclarity:target_freq",
            1500.0,
            8000.0,
            100.0,
            0,
            4000.0,
        ),
        spec(
            "Clarity Drive",
            "Treble harmonic generation strength",
            "bigclarity:drive",
            0.0,
            1.0,
            0.05,
            2,
            0.3,
        ),
        spec(
            "Space",
            "1.0 is neutral; above 1.5 can alter phase in hard-panned audio",
            "bigspace:width",
            0.0,
            2.0,
            0.05,
            2,
            1.2,
        ),
        spec(
            "Bass Centre (Hz)",
            "Keep low frequencies centred in the stereo image",
            "bigspace:bass_keep_hz",
            40.0,
            400.0,
            10.0,
            0,
            150.0,
        ),
        spec(
            "Space Mix",
            "Amount of stereo processing mixed with the original",
            "bigspace:mix",
            0.0,
            1.0,
            0.05,
            2,
            1.0,
        ),
        spec(
            "Crossfeed (Headphones)",
            "Filtered channel blending for headphones; use zero on speakers",
            "bigcross:amount",
            0.0,
            1.0,
            0.05,
            2,
            0.0,
        ),
        spec(
            "Crossfeed Cutoff (Hz)",
            "Low-pass cutoff of the signal blended between channels",
            "bigcross:cutoff_hz",
            400.0,
            1500.0,
            50.0,
            0,
            700.0,
        ),
        spec(
            "Crossfeed Delay (µs)",
            "Extra delay, 0–300 µs, on top of the head-shadow filter's own delay",
            "bigcross:delay_us",
            0.0,
            300.0,
            10.0,
            0,
            53.0,
        ),
        spec(
            "Spatialization",
            "Plays stereo as two speakers in front of you; for headphones",
            HRTF_MODE,
            0.0,
            2.0,
            1.0,
            0,
            0.0,
        ),
        spec(
            "100 Hz",
            "Low shelf: gain below this frequency, in dB",
            "bigeq:low",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "300 Hz",
            "Gain around this frequency, in dB",
            "bigeq:300",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "1 kHz",
            "Gain around this frequency, in dB",
            "bigeq:1k",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "3 kHz",
            "Gain around this frequency, in dB",
            "bigeq:3k",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "6 kHz",
            "Gain around this frequency, in dB",
            "bigeq:6k",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "12 kHz",
            "High shelf: gain above this frequency, in dB",
            "bigeq:high",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "Compression",
            "Higher values reduce dynamics and raise average loudness",
            "bigloud:amount",
            0.0,
            1.0,
            0.05,
            2,
            0.4,
        ),
        spec(
            "Peak Limiter",
            "Off passes the peaks unchanged, above 0 dBFS when the source has them",
            "bigloud:limiter",
            0.0,
            1.0,
            1.0,
            0,
            1.0,
        ),
        spec(
            "Output Ceiling (dB)",
            "Peak ceiling, including peaks between samples (4× true-peak detection)",
            "bigloud:ceiling_db",
            -12.0,
            0.0,
            0.1,
            1,
            -1.0,
        ),
        spec(
            "Limiter Release",
            "Time to recover after a peak: shorter sounds denser and louder, longer sounds cleaner",
            "bigloud:release_ms",
            5.0,
            200.0,
            1.0,
            0,
            10.0,
        ),
        spec(
            "Compression Mix",
            "Amount of compressed audio mixed with the original",
            "bigloud:mix",
            0.0,
            1.0,
            0.05,
            2,
            1.0,
        ),
    ]
}
