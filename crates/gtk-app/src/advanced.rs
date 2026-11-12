//! Ajustes avançados and its Equalizador page: every control of the chain
//! a person tunes, in the order the sound passes through them.
use crate::client::{send, Client};
use crate::controls::{self, slider_row, switch_row, Controls, Slider, Spec, Unit};
use crate::daemon::{Command, State};
use crate::presets::Presets;
use crate::{icon_tile, n, targets, tr};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// The six bands: parameter, frequency, and what an edge band also changes.
const BANDS: [(&str, &str, &str); 6] = [
    (
        "bigeq:low",
        "100 Hz",
        n("Also changes everything below 100 Hz"),
    ),
    ("bigeq:300", "300 Hz", ""),
    ("bigeq:1k", "1 kHz", ""),
    ("bigeq:3k", "3 kHz", ""),
    ("bigeq:6k", "6 kHz", ""),
    (
        "bigeq:high",
        "12 kHz",
        n("Also changes everything above 12 kHz"),
    ),
];
/// The centre of each band, and the ends of the curve's axis.
const BAND_HZ: [f32; 6] = [100.0, 300.0, 1000.0, 3000.0, 6000.0, 12000.0];
const AXIS_HZ: (f32, f32) = (30.0, 20000.0);
/// The rate big-eq runs at in the device graphs.
const RATE: f32 = 48000.0;

/// The head models of the HRTF stage as the daemon names them, in the
/// order of the list.
const HEAD_MODELS: [&str; 2] = ["Neumann KU100", "KEMAR"];

/// The detailed controls: parameter, title, subtitle, the range shown and
/// its step, the factor from the parameter's value, and the unit. The
/// ranges are the daemon's.
type Detail = (
    &'static str,
    &'static str,
    &'static str,
    f64,
    f64,
    f64,
    f64,
    Unit,
);
const DETAILED: [Detail; 7] = [
    (
        "bigbass:target_freq",
        n("Bass frequency"),
        n("Where the speaker stops playing bass; below it the bass is recreated from harmonics"),
        40.0,
        300.0,
        1.0,
        1.0,
        Unit::Hz,
    ),
    (
        "bigclarity:target_freq",
        n("Clarity frequency"),
        n("From here up, treble harmonics add brightness"),
        1.5,
        8.0,
        0.1,
        0.001,
        Unit::KHz,
    ),
    (
        "bigspace:width",
        n("Stereo width"),
        n("Opens the sides; 1.0 leaves it as it is. Raise it with care."),
        0.0,
        2.0,
        0.01,
        1.0,
        Unit::Times,
    ),
    (
        "bigspace:bass_keep_hz",
        n("Bass centre"),
        n("Below this frequency the bass stays in the centre, without widening"),
        40.0,
        400.0,
        1.0,
        1.0,
        Unit::Hz,
    ),
    (
        "bigbass:loudness_db",
        n("Input gain"),
        n("Volume before the protection; careful with distortion"),
        -12.0,
        12.0,
        0.5,
        1.0,
        Unit::Db,
    ),
    (
        "bigloud:ceiling_db",
        n("Output ceiling"),
        n("The highest level that reaches the output"),
        -12.0,
        0.0,
        0.1,
        1.0,
        Unit::Db,
    ),
    (
        "bigloud:release_ms",
        n("Protection release"),
        n("Shorter sounds denser and louder, longer sounds cleaner"),
        5.0,
        200.0,
        1.0,
        1.0,
        Unit::Ms,
    ),
];

fn detail(param: &str) -> Spec {
    let (param, title, subtitle, min, max, step, factor, unit) = *DETAILED
        .iter()
        .find(|detail| detail.0 == param)
        .expect("a detailed control");
    Spec::new(param, title, subtitle, min, max, step, factor, unit)
}

fn bands(state: &State) -> [f32; 6] {
    BANDS.map(|(param, _, _)| state.parameters.get(param).copied().unwrap_or_default() as f32)
}

fn reference_bands(reference: &HashMap<String, f64>) -> Option<[f32; 6]> {
    let mut gains = [0.0; 6];
    for (gain, (param, _, _)) in gains.iter_mut().zip(BANDS) {
        *gain = *reference.get(param)? as f32;
    }
    Some(gains)
}

/// What the equalizer plays: flat, the optimization's, or the person's own.
pub fn equalizer_summary(gains: [f32; 6], reference: Option<[f32; 6]>) -> String {
    if gains.iter().all(|gain| gain.abs() < 0.05) {
        tr("Flat")
    } else if reference.is_some_and(|reference| {
        gains
            .iter()
            .zip(reference)
            .all(|(gain, wanted)| (gain - wanted).abs() < 0.05)
    }) {
        tr("From the optimization")
    } else {
        tr("Custom")
    }
}

pub struct Advanced {
    pub page: adw::PreferencesPage,
    /// Clipping protection, where "Acima de 100% pode distorcer" leads.
    pub limiter: gtk::Switch,
    intro: gtk::Label,
    equalizer: gtk::Label,
    ceiling: adw::PreferencesRow,
    release: adw::PreferencesRow,
    protection: adw::PreferencesGroup,
    head_model: adw::ComboRow,
}

impl Advanced {
    pub fn new(
        controls: &Controls,
        presets: &Rc<Presets>,
        client: &Weak<Client>,
        updating: &Rc<Cell<bool>>,
    ) -> Self {
        let page = adw::PreferencesPage::new();
        let intro = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .css_classes(["dim-label"])
            .build();
        let save = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("document-save-symbolic")
                    .label(tr("Save as preset…"))
                    .build(),
            )
            .valign(gtk::Align::Center)
            .build();
        let weak = Rc::downgrade(presets);
        save.connect_clicked(move |button| {
            if let Some(presets) = weak.upgrade() {
                presets.save(button.upcast_ref());
            }
        });
        let head = gtk::Box::builder().spacing(12).build();
        head.append(&intro);
        head.append(&save);
        let top = adw::PreferencesGroup::new();
        top.add(&head);
        page.add(&top);

        let row = |spec: Spec| {
            let slider = controls.slider(spec, gtk::Orientation::Horizontal, true);
            value_row(&slider)
        };
        let group = |title: &str| adw::PreferencesGroup::builder().title(title).build();

        let bass = group(&tr("Bass boost"));
        bass.add(&row(detail("bigbass:target_freq")));
        bass.add(&switch_row(
            &controls.switch("bigbass:cut_dry_lows"),
            &tr("Filter original bass"),
            &tr("Removes the bass the speaker cannot play, after recreating it"),
        ));
        page.add(&bass);

        let clarity = group(&tr("Clarity"));
        clarity.add(&row(detail("bigclarity:target_freq")));
        page.add(&clarity);

        let stereo = group(&tr("Stereo"));
        stereo.add(&row(detail("bigspace:width")));
        stereo.add(&row(detail("bigspace:bass_keep_hz")));
        page.add(&stereo);

        let depth = group(&tr("Depth"));
        let head_model = adw::ComboRow::builder()
            .title(tr("Head model (HRTF)"))
            .subtitle(tr(
                "Measurements used in Natural and Intense. Changing it pauses the sound for a moment.",
            ))
            .model(&gtk::StringList::new(&[
                &tr("Neumann KU100 (default)"),
                HEAD_MODELS[1],
            ]))
            .factory(&head_model_factory(false))
            .list_factory(&head_model_factory(true))
            .build();
        let (client, updating) = (client.clone(), updating.clone());
        head_model.connect_selected_notify(move |row| {
            if let Some(&name) = HEAD_MODELS.get(row.selected() as usize) {
                if !updating.get() {
                    send(&client, row, Command::HeadModel(name));
                }
            }
        });
        depth.add(&head_model);
        page.add(&depth);

        let equalizer = gtk::Label::builder()
            .css_classes(["dim-label"])
            .valign(gtk::Align::Center)
            .build();
        let equalizer_row = adw::ActionRow::builder()
            .title(tr("Equalizer"))
            .subtitle(tr(
                "Raises or lowers what is already in the music, in six bands",
            ))
            .activatable(true)
            .action_name("navigation.push")
            .action_target(&"equalizer".to_variant())
            .build();
        equalizer_row.add_prefix(&icon_tile(&targets::equalizer_icon()));
        equalizer_row.add_suffix(&equalizer);
        equalizer_row.add_suffix(
            &gtk::Image::builder()
                .icon_name("go-next-symbolic")
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        let equalizer_group = adw::PreferencesGroup::new();
        equalizer_group.add(&equalizer_row);
        page.add(&equalizer_group);

        let protection = group(&tr("Volume and protection"));
        protection.add(&row(detail("bigbass:loudness_db")));
        let limiter = controls.switch("bigloud:limiter");
        protection.add(&switch_row(
            &limiter,
            &tr("Clipping protection"),
            &tr("Holds peaks before they distort"),
        ));
        let ceiling = row(detail("bigloud:ceiling_db"));
        let release = row(detail("bigloud:release_ms"));
        protection.add(&ceiling);
        protection.add(&release);
        page.add(&protection);

        Advanced {
            page,
            limiter,
            intro,
            equalizer,
            ceiling,
            release,
            protection,
            head_model,
        }
    }

    /// Show `state`, whose optimization sets `reference`; called with the
    /// shared `updating` flag set.
    pub fn sync(&self, state: &State, reference: Option<&HashMap<String, f64>>) {
        self.intro.set_text(
            &tr("They apply to {device}. The groups follow the order the sound passes through them.")
                .replace("{device}", &state.device_description),
        );
        self.equalizer.set_text(&equalizer_summary(
            bands(state),
            reference.and_then(reference_bands),
        ));
        let limiter = state
            .parameters
            .get("bigloud:limiter")
            .is_none_or(|on| *on > 0.5);
        self.ceiling.set_sensitive(limiter);
        self.release.set_sensitive(limiter);
        self.protection.set_description(
            (!limiter)
                .then(|| tr("Ceiling and release apply with the protection on"))
                .as_deref(),
        );
        if let Some(index) = HEAD_MODELS
            .iter()
            .position(|name| *name == state.head_model)
        {
            self.head_model.set_selected(index as u32);
        }
    }
}

fn set_bands(client: &Weak<Client>, button: &gtk::Button, gains: [f32; 6]) {
    for ((param, _, _), gain) in BANDS.iter().zip(gains) {
        send(client, button, Command::Set(param, f64::from(gain)));
    }
}

/// The head models in full, so the row's subtitle wraps instead of the
/// model shortening; in the `list`, a check mark on the model in use.
fn head_model_factory(list: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let child = gtk::Box::builder().spacing(6).build();
        child.append(&gtk::Label::builder().xalign(0.0).hexpand(true).build());
        if list {
            let check = gtk::Image::builder()
                .icon_name("object-select-symbolic")
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            item.bind_property("selected", &check, "opacity")
                .transform_to(|_, selected: bool| Some(f64::from(u8::from(selected))))
                .sync_create()
                .build();
            child.append(&check);
        }
        item.set_child(Some(&child));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|text| text.string())
            .unwrap_or_default();
        item.set_accessible_label(&text);
        if let Some(label) = item
            .child()
            .and_then(|child| child.first_child())
            .and_downcast::<gtk::Label>()
        {
            label.set_text(&text);
        }
    });
    factory
}

/// A row of a detailed control: the title and the number on one line, the
/// slider under them.
fn value_row(slider: &Slider) -> adw::PreferencesRow {
    slider.hint.set_halign(gtk::Align::End);
    slider_row(
        &slider.spec.title,
        &slider.spec.subtitle,
        &slider.value,
        &slider.scale,
        Some(&slider.hint),
    )
}

/// The six bands as vertical sliders over the curve of their sum, as
/// big-eq plays it.
pub struct Equalizer {
    pub page: adw::PreferencesPage,
    area: gtk::DrawingArea,
    legend: gtk::Label,
    flat: gtk::Button,
    restore: gtk::Button,
    sliders: Vec<Rc<Slider>>,
}

/// The curve's points in `area` for `gains`: each band's frequency at the
/// centre of its slider, log spaced between them, 30 Hz and 20 kHz at the
/// edges, and the sliders' travel for ±12 dB. A larger sum runs along the
/// edge. `None` before the sliders are laid out.
fn curve(
    area: &gtk::DrawingArea,
    sliders: &[gtk::Scale],
    gains: [f32; 6],
) -> Option<Vec<(f64, f64)>> {
    let mut columns = Vec::new();
    let mut track = (0.0, 0.0);
    for scale in sliders {
        let bounds = scale.compute_bounds(area)?;
        columns.push(f64::from(bounds.x() + bounds.width() / 2.0));
        // The slider's centre stops half a slider inside each end.
        let inset = f64::from(bounds.width()) / 2.0;
        track = (
            f64::from(bounds.y()) + inset,
            f64::from(bounds.y() + bounds.height()) - inset,
        );
    }
    if track.1 <= track.0 {
        return None;
    }
    let mut anchors = vec![(AXIS_HZ.0, 0.0)];
    anchors.extend(BAND_HZ.iter().copied().zip(columns));
    anchors.push((AXIS_HZ.1, f64::from(area.width())));
    let height = f64::from(area.height());
    let y = |db: f64| (track.0 + (track.1 - track.0) * (12.0 - db) / 24.0).clamp(1.0, height - 1.0);
    let mut points = Vec::new();
    for pair in anchors.windows(2) {
        let ((f1, x1), (f2, x2)) = (pair[0], pair[1]);
        const STEPS: u32 = 24;
        for step in 0..STEPS {
            let t = f64::from(step) / f64::from(STEPS);
            let freq = f64::from(f1) * (f64::from(f2) / f64::from(f1)).powf(t);
            points.push((
                x1 + (x2 - x1) * t,
                y(big_eq::response_db(RATE, gains, freq as f32)),
            ));
        }
    }
    let (_, last) = anchors[anchors.len() - 1];
    points.push((last, y(big_eq::response_db(RATE, gains, AXIS_HZ.1))));
    Some(points)
}

impl Equalizer {
    pub fn new(controls: &Controls, client: &Weak<Client>) -> Rc<Self> {
        let page = adw::PreferencesPage::new();
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_spacing(8)
            .css_classes(["eq-bands"])
            .build();
        let mut sliders = Vec::new();
        for (column, (param, name, edge)) in BANDS.iter().enumerate() {
            let column = column as i32;
            let mut spec = Spec::new(param, "", edge, -12.0, 12.0, 0.5, 1.0, Unit::Db);
            spec.title = tr("Equalizer, {band}").replace("{band}", name);
            let slider = controls.slider(spec, gtk::Orientation::Vertical, false);
            slider.scale.set_inverted(true);
            slider.scale.set_has_origin(false);
            slider.scale.set_halign(gtk::Align::Center);
            slider.scale.set_height_request(200);
            slider.value.add_css_class("control-value");
            slider.value.set_halign(gtk::Align::Center);
            slider.value.set_alignment(0.5);
            // The typed number fits five characters; the shown one, with its
            // unit, sizes the column at the narrowest window.
            slider.value.set_width_chars(5);
            slider.value.set_max_width_chars(5);
            let label = gtk::Label::builder()
                .label(*name)
                .css_classes(["heading"])
                .build();
            if !edge.is_empty() {
                label.set_tooltip_text(Some(&tr(edge)));
            }
            grid.attach(&slider.value, column, 0, 1, 1);
            grid.attach(&slider.scale, column, 1, 1, 1);
            grid.attach(&label, column, 2, 1, 1);
            // Across the bands: one band is typed at a time, and its range is wider than a column.
            slider.hint.set_halign(gtk::Align::Center);
            grid.attach(&slider.hint, 0, 3, BANDS.len() as i32, 1);
            sliders.push(slider);
        }
        let zero = gtk::Label::builder()
            .label("0 dB")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .margin_bottom(18)
            .can_target(false)
            .css_classes(["caption", "dim-label"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        grid.attach(&zero, 0, 1, 1, 1);

        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .can_target(false)
            .css_classes(["eq-curve"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let overlay = gtk::Overlay::builder().child(&area).build();
        overlay.add_overlay(&grid);
        overlay.set_measure_overlay(&grid, true);
        let card = gtk::Box::builder().css_classes(["card", "eq-card"]).build();
        card.append(&overlay);
        card.update_property(&[gtk::accessible::Property::Label(&tr("Equalizer bands"))]);
        let legend = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label", "eq-legend"])
            .build();
        let flat = gtk::Button::with_label(&tr("Flat"));
        let restore = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("edit-undo-symbolic")
                    .label(tr("Restore"))
                    .build(),
            )
            .build();
        let actions = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        actions.append(&flat);
        actions.append(&restore);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        column.append(&card);
        column.append(&legend);
        column.append(&actions);
        let group = adw::PreferencesGroup::new();
        group.add(&column);
        page.add(&group);

        let scales: Vec<glib::WeakRef<gtk::Scale>> = sliders
            .iter()
            .map(|slider| slider.scale.downgrade())
            .collect();
        area.set_draw_func(move |area, cr, _, height| {
            let scales: Vec<gtk::Scale> =
                scales.iter().filter_map(|scale| scale.upgrade()).collect();
            let gains = std::array::from_fn(|band| {
                scales.get(band).map_or(0.0, |scale| scale.value() as f32)
            });
            let Some(points) = curve(area, &scales, gains) else {
                return;
            };
            let accent = area.color();
            let ink = area.parent().map_or(accent, |parent| parent.color());
            let zero_y = scales
                .first()
                .and_then(|scale| scale.compute_bounds(area))
                .map_or(f64::from(height) / 2.0, |bounds| {
                    f64::from(bounds.y() + bounds.height() / 2.0)
                });
            let width = f64::from(area.width());
            cr.set_line_width(1.0);
            cr.set_source_rgba(
                f64::from(ink.red()),
                f64::from(ink.green()),
                f64::from(ink.blue()),
                0.15,
            );
            cr.move_to(0.0, zero_y.round() + 0.5);
            cr.line_to(width, zero_y.round() + 0.5);
            let _ = cr.stroke();
            let rgb = (
                f64::from(accent.red()),
                f64::from(accent.green()),
                f64::from(accent.blue()),
            );
            cr.move_to(0.0, zero_y);
            for (x, y) in &points {
                cr.line_to(*x, *y);
            }
            cr.line_to(width, zero_y);
            cr.close_path();
            cr.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.12);
            let _ = cr.fill();
            for (index, (x, y)) in points.iter().enumerate() {
                if index == 0 {
                    cr.move_to(*x, *y);
                } else {
                    cr.line_to(*x, *y);
                }
            }
            cr.set_line_width(2.0);
            cr.set_line_join(gtk::cairo::LineJoin::Round);
            cr.set_source_rgba(rgb.0, rgb.1, rgb.2, 1.0);
            let _ = cr.stroke();
        });

        let equalizer = Rc::new(Equalizer {
            page,
            area,
            legend,
            flat,
            restore,
            sliders,
        });
        // Redrawn only when a band moves.
        for slider in &equalizer.sliders {
            let weak = Rc::downgrade(&equalizer);
            slider.scale.connect_value_changed(move |_| {
                if let Some(equalizer) = weak.upgrade() {
                    equalizer.area.queue_draw();
                    equalizer.describe();
                }
            });
        }
        let flat = client.clone();
        equalizer
            .flat
            .connect_clicked(move |button| set_bands(&flat, button, [0.0; 6]));
        let (weak, restore) = (Rc::downgrade(&equalizer), client.clone());
        equalizer.restore.connect_clicked(move |button| {
            if let Some(gains) = weak.upgrade().and_then(|equalizer| equalizer.reference()) {
                set_bands(&restore, button, gains);
            }
        });
        equalizer
    }

    fn gains(&self) -> [f32; 6] {
        std::array::from_fn(|band| self.sliders[band].scale.value() as f32)
    }

    fn reference(&self) -> Option<[f32; 6]> {
        let mut gains = [0.0; 6];
        for (gain, slider) in gains.iter_mut().zip(&self.sliders) {
            *gain = slider.reference()? as f32;
        }
        Some(gains)
    }

    /// The legend and the buttons for the bands as they are.
    fn describe(&self) {
        let gains = self.gains();
        let flat = gains.iter().all(|gain| gain.abs() < 0.05);
        self.flat.set_sensitive(!flat);
        self.restore
            .set_sensitive(self.reference().is_some_and(|reference| {
                gains
                    .iter()
                    .zip(reference)
                    .any(|(gain, wanted)| (gain - wanted).abs() >= 0.05)
            }));
        if flat {
            self.legend.set_text(&tr(
                "The line shows how the sound comes out with the six bands together: as it is.",
            ));
            return;
        }
        let (mut low, mut high) = (f64::MAX, f64::MIN);
        let steps = 400;
        for step in 0..=steps {
            let t = f64::from(step) / f64::from(steps);
            let freq = f64::from(AXIS_HZ.0) * (f64::from(AXIS_HZ.1) / f64::from(AXIS_HZ.0)).powf(t);
            let db = big_eq::response_db(RATE, gains, freq as f32);
            low = low.min(db);
            high = high.max(db);
        }
        let round = |db: f64| (db * 10.0).round() / 10.0;
        self.legend.set_text(
            &tr("The line shows how the sound comes out with the six bands together: from {low} to {high}.")
                .replace("{low}", &controls::text(round(low), Unit::Db))
                .replace("{high}", &controls::text(round(high), Unit::Db)),
        );
    }

    /// Show the optimization's equalizer; called once its values are known.
    pub fn sync(&self, state: &State) {
        let target = targets::title(&state.profile);
        self.restore.set_tooltip_text(Some(
            &tr("Back to the equalizer of {target}").replace("{target}", &target),
        ));
        self.describe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every bundled profile is a target's, and its values sit on the
    /// detailed sliders.
    #[test]
    fn bundled_profiles_fit_the_controls() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../daemon/data/profiles");
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let profile: serde_json::Value =
                serde_json::from_slice(&std::fs::read(entry.unwrap().path()).unwrap()).unwrap();
            let name = profile["name"].as_str().unwrap();
            let target = targets::of_profile(name).unwrap();
            assert_eq!(profile["base"], target.base, "{name}");
            found.push(target.base);
            for (param, _, _, min, max, step, factor, _) in DETAILED {
                let shown = profile["params"][param].as_f64().unwrap() * factor;
                let steps = (shown - min) / step;
                assert!((min..=max).contains(&shown), "{name} {param}");
                assert!((steps - steps.round()).abs() < 1e-6, "{name} {param}");
            }
        }
        found.sort_unstable();
        let mut bases = targets::TARGETS.map(|target| target.base);
        bases.sort_unstable();
        assert_eq!(found, bases);
    }
}
