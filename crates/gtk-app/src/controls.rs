//! The controls that set the audio chain: how their numbers read and are
//! typed, the sliders with the mark of the optimization in use, and the
//! state reaching every control.
use crate::client::{Client, Command, drag, send};
use crate::tr;
use bigsound_core::state::State;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// How a value reads: its decimals and unit.
#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    /// A 0–100 amount, without unit.
    Plain,
    Hz,
    KHz,
    Times,
    Db,
    Ms,
    Percent,
}

impl Unit {
    fn decimals(self) -> usize {
        match self {
            Unit::Plain | Unit::Hz | Unit::Ms | Unit::Percent => 0,
            Unit::KHz | Unit::Db => 1,
            Unit::Times => 2,
        }
    }

    /// The unit as a screen reader says it.
    fn name(self) -> Option<String> {
        match self {
            Unit::Plain => None,
            Unit::Hz => Some(tr("hertz")),
            Unit::KHz => Some(tr("kilohertz")),
            Unit::Times => Some(tr("times")),
            Unit::Db => Some(tr("decibels")),
            Unit::Ms => Some(tr("milliseconds")),
            Unit::Percent => Some(tr("percent")),
        }
    }
}

/// `value` with the unit's decimals, the locale's decimal separator and a
/// real minus sign.
pub fn number(value: f64, unit: Unit) -> String {
    decimal(value, unit.decimals())
}

/// `value` with `digits` decimals, the locale's decimal separator and a
/// real minus sign.
pub fn decimal(value: f64, digits: usize) -> String {
    let mut text = format!("{value:.digits$}");
    // A value that rounds to zero reads without a sign.
    if text
        .trim_start_matches('-')
        .chars()
        .all(|c| c == '0' || c == '.')
    {
        text = text.trim_start_matches('-').to_string();
    }
    text.replace('.', &gettextrs::pgettext("decimal separator", "."))
        .replace('-', "\u{2212}")
}

/// `count` with its thousands grouped as the language writes them.
pub fn grouped(count: usize) -> String {
    let separator = gettextrs::pgettext("thousands separator", ",");
    let digits = count.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push_str(&separator);
        }
        text.push(digit);
    }
    text
}

/// `value` as it reads beside its control: a gain in dB takes a plus sign.
pub fn text(value: f64, unit: Unit) -> String {
    let bare = number(value, unit);
    let gain = matches!(unit, Unit::Db)
        && !bare.starts_with('\u{2212}')
        && bare.chars().any(|c| c.is_ascii_digit() && c != '0');
    if gain {
        with_unit(&format!("+{bare}"), unit)
    } else {
        with_unit(&bare, unit)
    }
}

/// `number` followed by `unit`'s symbol, as the language writes the two.
pub fn with_unit(number: &str, unit: Unit) -> String {
    let template = match unit {
        Unit::Plain => return number.to_owned(),
        Unit::Times => tr("{value}×"),
        Unit::Db => tr("{value} dB"),
        Unit::Hz => tr("{value} Hz"),
        Unit::KHz => tr("{value} kHz"),
        Unit::Ms => tr("{value} ms"),
        Unit::Percent => tr("{value}%"),
    };
    template.replace("{value}", number)
}

/// The number a person typed, with either decimal separator and either
/// minus sign, ignoring a unit after it.
fn parse(text: &str) -> Option<f64> {
    let text = text.trim().replace('\u{2212}', "-").replace(',', ".");
    let end = text
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (c == '-' && i == 0)))
        .map_or(text.len(), |(i, _)| i);
    text[..end]
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite())
}

/// One control of the chain as a slider: BigSound's parameter and the
/// range shown, `factor` times the parameter's value.
pub struct Spec {
    pub param: &'static str,
    pub title: String,
    pub subtitle: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub factor: f64,
    pub unit: Unit,
}

impl Spec {
    /// A 0–100 amount over a 0–1 parameter.
    pub fn amount(param: &'static str, title: &str, subtitle: &str) -> Self {
        Spec {
            param,
            title: tr(title),
            subtitle: tr(subtitle),
            min: 0.0,
            max: 100.0,
            step: 1.0,
            factor: 100.0,
            unit: Unit::Plain,
        }
    }

    #[expect(clippy::too_many_arguments, reason = "one row of a table of controls")]
    pub fn new(
        param: &'static str,
        title: &str,
        subtitle: &str,
        min: f64,
        max: f64,
        step: f64,
        factor: f64,
        unit: Unit,
    ) -> Self {
        Spec {
            param,
            title: tr(title),
            subtitle: tr(subtitle),
            min,
            max,
            step,
            factor,
            unit,
        }
    }

    pub fn snap(&self, value: f64) -> f64 {
        ((value.clamp(self.min, self.max) / self.step).round() * self.step)
            .clamp(self.min, self.max)
    }
}

/// A slider and the number beside it, which can be typed.
pub struct Slider {
    pub spec: Spec,
    pub scale: gtk::Scale,
    pub value: gtk::EditableLabel,
    /// The range of the number while it is typed, under its row.
    pub hint: gtk::Revealer,
    /// The value of the optimization in use, shown as a mark when `marked`.
    mark: Cell<Option<f64>>,
    marked: bool,
}

impl Slider {
    /// A slider for `spec` that runs `moved` on each value it takes;
    /// `marked` shows the value of the optimization in use on it.
    pub fn new(
        spec: Spec,
        orientation: gtk::Orientation,
        marked: bool,
        moved: impl Fn(&Slider) + 'static,
    ) -> Rc<Self> {
        let scale = big_gtk_kit::slider::with_range(orientation, spec.min, spec.max, spec.step);
        scale.set_digits(spec.unit.decimals() as i32);
        scale.set_draw_value(false);
        if marked {
            scale.add_css_class("reference");
        }
        scale.update_property(&[gtk::accessible::Property::Label(&spec.title)]);
        if !spec.subtitle.is_empty() {
            scale.update_property(&[gtk::accessible::Property::Description(&spec.subtitle)]);
        }
        let value = number_label();
        let hint = gtk::Revealer::new();
        typed_number(
            (spec.min, spec.max),
            spec.step,
            spec.unit,
            &value,
            &hint,
            &scale.adjustment(),
        );
        let slider = Rc::new(Slider {
            spec,
            scale,
            value,
            hint,
            mark: Cell::new(None),
            marked,
        });
        slider.describe();
        let weak = Rc::downgrade(&slider);
        slider.scale.connect_value_changed(move |_| {
            if let Some(slider) = weak.upgrade() {
                slider.describe();
                moved(&slider);
            }
        });
        slider
    }

    /// Usable while `on`: the scale and its typed number each, as AT-SPI
    /// tells a control's own sensitivity, not its row's.
    pub fn offer(&self, on: bool) {
        self.scale.set_sensitive(on);
        self.value.set_sensitive(on);
    }

    /// What a screen reader says for the slider's value.
    fn describe(&self) {
        let value = self.scale.value();
        let mut said = if self.spec.unit == Unit::Plain {
            tr("{title}: {value} of 100")
                .replace("{title}", &self.spec.title)
                .replace("{value}", &number(value, Unit::Plain))
        } else {
            text(value, self.spec.unit)
        };
        let mark = self.mark.get().filter(|_| self.marked).map(|mark| {
            tr("Optimization value: {value}").replace("{value}", &text(mark, self.spec.unit))
        });
        if let Some(mark) = &mark {
            said = format!("{said}; {mark}");
        }
        self.scale.set_tooltip_text(mark.as_deref());
        self.scale
            .update_property(&[gtk::accessible::Property::ValueText(&said)]);
        let shown = text(value, self.spec.unit);
        let name = match self.spec.unit.name() {
            Some(unit) => tr("{title}, in {unit}: {value}")
                .replace("{title}", &self.spec.title)
                .replace("{unit}", &unit)
                .replace("{value}", &shown),
            None => format!("{}: {shown}", self.spec.title),
        };
        self.value
            .update_property(&[gtk::accessible::Property::Label(&name)]);
        if !self.value.is_editing() {
            self.value.set_text(&shown);
        }
    }

    fn set_mark(&self, mark: Option<f64>) {
        if self.mark.replace(mark) == mark || !self.marked {
            return;
        }
        self.scale.clear_marks();
        if let Some(mark) = mark {
            self.scale.add_mark(mark, gtk::PositionType::Top, None);
        }
        self.describe();
    }

    pub fn reference(&self) -> Option<f64> {
        self.mark.get()
    }
}

/// `title`, the value of `slider` at the right, over the slider.
pub(crate) fn titled_slider(title: &str, slider: &Slider) -> gtk::Box {
    let name = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    let header = gtk::Box::builder().spacing(12).build();
    header.append(&name);
    header.append(&slider.value);
    let line = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    line.append(&header);
    line.append(&slider.scale);
    line.append(&slider.hint);
    line
}

/// The "From 0 to 100" under a number being typed, or what is wrong with it.
fn range_hint(range: (f64, f64), unit: Unit, typed: Option<f64>) -> (String, bool) {
    let (min, max) = (text(range.0, unit), text(range.1, unit));
    match typed {
        Some(value) if value > range.1 => (tr("The maximum is {max}").replace("{max}", &max), true),
        Some(value) if value < range.0 => (tr("The minimum is {min}").replace("{min}", &min), true),
        _ => (
            tr("From {min} to {max}")
                .replace("{min}", &min)
                .replace("{max}", &max),
            false,
        ),
    }
}

/// A number the person can type, made one by [`typed_number`].
pub fn number_label() -> gtk::EditableLabel {
    // GTK names no widget of the generic role an editable label has.
    gtk::EditableLabel::builder()
        .accessible_role(gtk::AccessibleRole::TextBox)
        .css_classes(["numeric"])
        .build()
}

/// Make `value` a number the person can type for `adjustment`, between `min`
/// and `max` in steps of `step`: digits, and a decimal separator or a minus
/// sign where the range has them. Enter or leaving applies it within the
/// range; Escape or an empty field keeps the old value.
pub fn typed_number(
    (min, max): (f64, f64),
    step: f64,
    unit: Unit,
    value: &gtk::EditableLabel,
    hint: &gtk::Revealer,
    adjustment: &gtk::Adjustment,
) {
    value.set_alignment(1.0);
    let chars = text(min, unit)
        .chars()
        .count()
        .max(text(max, unit).chars().count()) as i32;
    value.set_width_chars(chars);
    value.set_max_width_chars(chars);
    value.set_tooltip_text(Some(&tr("Click to type")));
    value.set_cursor_from_name(Some("pointer"));
    let bounds = (min, max);
    let message = range_message(value, hint, bounds, unit);
    if let Some(entry) = value.delegate().and_downcast::<gtk::Text>() {
        filter_typing(&entry, value, unit.decimals() > 0, min < 0.0);
        let editable = value.downgrade();
        entry.connect_changed(move |entry| {
            let Some(value) = editable.upgrade().filter(|value| value.is_editing()) else {
                return;
            };
            let (said, over) = range_hint(bounds, unit, parse(&entry.text()));
            message.set_text(&said);
            invalid(&value, over);
            if over {
                message.remove_css_class("dim-label");
                message.add_css_class("warning");
            } else {
                message.remove_css_class("warning");
                message.add_css_class("dim-label");
            }
        });
    }
    apply_when_typed(value, hint, adjustment, bounds, step, unit);
}

/// The hint under `value` in `hint`: the range of `bounds`, which describes
/// the number, revealed or not, and comes back once out of sight.
fn range_message(
    value: &gtk::EditableLabel,
    hint: &gtk::Revealer,
    bounds: (f64, f64),
    unit: Unit,
) -> gtk::Label {
    let (range, _) = range_hint(bounds, unit, None);
    let message = gtk::Label::builder()
        .label(&range)
        .xalign(1.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
        .build();
    big_gtk_kit::accessible::relate(
        value,
        gtk::AccessibleRelation::DescribedBy,
        &[message.upcast_ref()],
    );
    hint.set_child(Some(&message));
    hint.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    let shown = message.clone();
    hint.connect_child_revealed_notify(move |hint| {
        if !hint.is_child_revealed() {
            shown.set_text(&range);
            shown.remove_css_class("warning");
            shown.add_css_class("dim-label");
        }
    });
    message
}

/// Let `entry`, the text of `value`, take digits only, and a decimal
/// separator or a leading minus sign where the range has them. Only what
/// the person types is filtered: the shown text has its unit.
fn filter_typing(entry: &gtk::Text, value: &gtk::EditableLabel, decimals: bool, negative: bool) {
    entry.set_input_purpose(if decimals || negative {
        gtk::InputPurpose::Number
    } else {
        gtk::InputPurpose::Digits
    });
    let inserting = Rc::new(Cell::new(false));
    let editable = value.downgrade();
    entry.connect_insert_text(move |entry, text, position| {
        if inserting.get() || !editable.upgrade().is_some_and(|value| value.is_editing()) {
            return;
        }
        let at_start = *position == 0;
        let kept: String = text
            .chars()
            .enumerate()
            .filter_map(|(i, c)| match c {
                '0'..='9' => Some(c),
                ',' | '.' if decimals => Some(c),
                '-' | '\u{2212}' if negative && at_start && i == 0 => Some('-'),
                _ => None,
            })
            .collect();
        if kept != text {
            entry.stop_signal_emission_by_name("insert-text");
            if !kept.is_empty() {
                inserting.set(true);
                entry.insert_text(&kept, position);
                inserting.set(false);
            }
        }
    });
}

/// Editing `value` shows the bare number and the hint; leaving it sets
/// `adjustment` to the number typed, snapped to `step` within `bounds`.
fn apply_when_typed(
    value: &gtk::EditableLabel,
    hint: &gtk::Revealer,
    adjustment: &gtk::Adjustment,
    (min, max): (f64, f64),
    step: f64,
    unit: Unit,
) {
    let (hint, adjustment) = (hint.clone(), adjustment.clone());
    value.connect_editing_notify(move |value| {
        let entry = value.delegate().and_downcast::<gtk::Text>();
        if value.is_editing() {
            value.set_text(&number(adjustment.value(), unit));
            if let Some(entry) = &entry {
                entry.set_max_length(6);
            }
            value.select_region(0, -1);
            hint.set_reveal_child(true);
        } else {
            hint.set_reveal_child(false);
            invalid(value, false);
            if let Some(entry) = &entry {
                entry.set_max_length(0);
            }
            if let Some(typed) = parse(&value.text()) {
                let snapped = ((typed.clamp(min, max) / step).round() * step).clamp(min, max);
                adjustment.set_value(snapped);
            }
            value.set_text(&text(adjustment.value(), unit));
        }
    });
}

/// Mark `value` as out of range, or not.
fn invalid(value: &gtk::EditableLabel, invalid: bool) {
    value.update_state(&[gtk::accessible::State::Invalid(if invalid {
        gtk::AccessibleInvalidState::True
    } else {
        gtk::AccessibleInvalidState::False
    })]);
}

/// A row with `title` and `value` on one line, `subtitle` under them and
/// `scale` across the row, then `below`, so the row fits a narrow window.
pub fn slider_row(
    title: &str,
    subtitle: &str,
    value: &impl IsA<gtk::Widget>,
    scale: &gtk::Scale,
    below: Option<&gtk::Revealer>,
) -> adw::PreferencesRow {
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();
    value.add_css_class("control-value");
    value.set_valign(gtk::Align::Center);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
    titles.append(&heading);
    if !subtitle.is_empty() {
        titles.append(
            &gtk::Label::builder()
                .label(subtitle)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["caption", "dim-label"])
                .build(),
        );
    }
    header.append(&titles);
    header.append(value);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["slider-row"])
        .build();
    body.append(&header);
    body.append(scale);
    if let Some(below) = below {
        body.append(below);
    }
    titled_row(title, &body)
}

/// A row of `child` that a screen reader reads as `title`. AdwPreferencesRow
/// (libadwaita 1.10) keeps its title for search and names nothing after it,
/// so the row would be read as an empty list item.
pub(crate) fn titled_row(title: &str, child: &impl IsA<gtk::Widget>) -> adw::PreferencesRow {
    let row = adw::PreferencesRow::builder()
        .title(title)
        .activatable(false)
        .focusable(false)
        .child(child)
        .build();
    row.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    row
}

/// A row of a quick adjustment: the title on the left, then "Less", the
/// slider, "More" and the number.
pub fn quick_row(slider: &Slider, tooltip: Option<&str>) -> adw::PreferencesRow {
    let end = |text: &str| {
        gtk::Label::builder()
            .label(text)
            .css_classes(["caption"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build()
    };
    // The slider keeps the width it has in the narrowest window; the title
    // takes the rest.
    slider.scale.set_width_request(158);
    slider.scale.set_valign(gtk::Align::Center);
    slider.value.add_css_class("control-value");
    slider.value.set_valign(gtk::Align::Center);
    // Its entry would pass its expansion up to the line.
    slider.value.set_hexpand(false);
    let line = gtk::Box::builder()
        .spacing(8)
        .valign(gtk::Align::Center)
        .build();
    line.append(&end(&tr("Less")));
    line.append(&slider.scale);
    line.append(&end(&tr("More")));
    line.append(&slider.value);
    let grid = gtk::Grid::builder()
        .column_spacing(16)
        .css_classes(["quick-row"])
        .build();
    grid.attach(&quick_titles(&slider.spec), 0, 0, 1, 1);
    grid.attach(&line, 1, 0, 1, 1);
    slider.hint.set_halign(gtk::Align::End);
    grid.attach(&slider.hint, 1, 1, 1, 1);
    let row = titled_row(&slider.spec.title, &grid);
    row.set_tooltip_text(tooltip);
    row
}

/// The title of a quick adjustment, and its subtitle when it has one.
fn quick_titles(spec: &Spec) -> gtk::Box {
    let titles = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    titles.append(
        &gtk::Label::builder()
            .label(&spec.title)
            .xalign(0.0)
            .wrap(true)
            .build(),
    );
    if !spec.subtitle.is_empty() {
        titles.append(
            &gtk::Label::builder()
                .label(&spec.subtitle)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["caption", "dim-label"])
                .build(),
        );
    }
    titles
}

/// A row with a switch for an on/off control.
pub fn switch_row(switch: &gtk::Switch, title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .build();
    row.set_subtitle_lines(2);
    switch.set_valign(gtk::Align::Center);
    switch.update_property(&[gtk::accessible::Property::Label(title)]);
    row.add_suffix(switch);
    row.set_activatable_widget(Some(switch));
    row
}

/// Every widget that sets a parameter. Each state read reaches all of
/// them.
pub struct Controls {
    sliders: RefCell<Vec<Rc<Slider>>>,
    switches: RefCell<Vec<(&'static str, gtk::Switch)>>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl Controls {
    pub fn new(client: Weak<Client>, updating: Rc<Cell<bool>>) -> Rc<Self> {
        Rc::new(Controls {
            sliders: RefCell::new(Vec::new()),
            switches: RefCell::new(Vec::new()),
            client,
            updating,
        })
    }

    /// A slider for `spec` that writes its value; `marked` shows the value
    /// of the optimization in use on it.
    pub fn slider(&self, spec: Spec, orientation: gtk::Orientation, marked: bool) -> Rc<Slider> {
        let client = self.client.clone();
        let updating = self.updating.clone();
        let slider = Slider::new(spec, orientation, marked, move |slider| {
            if !updating.get() {
                let value = slider.spec.snap(slider.scale.value()) / slider.spec.factor;
                drag(&client, slider.spec.param, value);
            }
        });
        self.sliders.borrow_mut().push(slider.clone());
        slider
    }

    /// A switch for an on/off parameter that writes its value.
    pub fn switch(&self, param: &'static str) -> gtk::Switch {
        let switch = gtk::Switch::new();
        let client = self.client.clone();
        let updating = self.updating.clone();
        switch.connect_active_notify(move |switch| {
            if !updating.get() {
                send(
                    &client,
                    switch,
                    Command::Set(param, if switch.is_active() { 1.0 } else { 0.0 }),
                );
            }
        });
        self.switches.borrow_mut().push((param, switch.clone()));
        switch
    }

    /// Show `state`; called with the shared `updating` flag set.
    pub fn sync(&self, state: &State) {
        for slider in self.sliders.borrow().iter() {
            if let Some(value) = state.parameters.get(slider.spec.param) {
                slider.scale.set_value(value * slider.spec.factor);
            }
        }
        for (param, switch) in self.switches.borrow().iter() {
            if let Some(value) = state.parameters.get(*param) {
                big_gtk_kit::switch::set_active(switch, *value > 0.5);
            }
        }
    }

    /// Mark the values of the optimization in use; `None` while unknown.
    pub fn mark(&self, reference: Option<&HashMap<String, f64>>) {
        for slider in self.sliders.borrow().iter() {
            let mark = reference
                .and_then(|params| params.get(slider.spec.param))
                .map(|value| value * slider.spec.factor);
            slider.set_mark(mark);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_with_sign_and_unit() {
        assert_eq!(text(4.0, Unit::Db), "+4.0 dB");
        assert_eq!(text(-1.0, Unit::Db), "\u{2212}1.0 dB");
        assert_eq!(text(-0.04, Unit::Db), "0.0 dB");
        assert_eq!(text(1.2, Unit::Times), "1.20×");
        assert_eq!(text(3.0, Unit::KHz), "3.0 kHz");
        assert_eq!(text(55.0, Unit::Plain), "55");
    }

    #[test]
    fn thousands_grouped() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1457, "1,457"),
            (100_000, "100,000"),
            (1_000_000, "1,000,000"),
        ];
        for (count, text) in cases {
            assert_eq!(grouped(count), text);
        }
    }

    #[test]
    fn typed_numbers_parse() {
        assert_eq!(parse("3,5"), Some(3.5));
        assert_eq!(parse("\u{2212}1,0 dB"), Some(-1.0));
        assert_eq!(parse("90 Hz"), Some(90.0));
        assert_eq!(parse(""), None);
        assert_eq!(parse("-"), None);
    }
}
