//! Ajustes avançados and its Equalizador page: every control of the chain
//! a person tunes, in the order the sound passes through them.
use crate::client::{send, Client};
use crate::controls::{self, slider_row, switch_row, Controls, Slider, Spec, Unit};
use crate::daemon::{Command, State};
use crate::presets::Presets;
use crate::{icon_tile, n, targets, tr};
use big_bass::control::Control;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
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
/// The ends of the curve's axis.
const AXIS_HZ: (f32, f32) = (30.0, 20000.0);
/// The rate big-eq runs at in the device graphs.
const RATE: f32 = 48000.0;

/// The detailed controls: parameter, title, subtitle, the module's range,
/// the step shown, the factor from the parameter's value to the number
/// shown, and the unit.
type Detail = (
    &'static str,
    &'static str,
    &'static str,
    Control,
    f64,
    f64,
    Unit,
);
const DETAILED: [Detail; 7] = [
    (
        "bigbass:target_freq",
        n("Bass frequency"),
        n("Where the speaker stops playing bass; below it the bass is recreated from harmonics"),
        big_bass::TARGET_FREQ,
        1.0,
        1.0,
        Unit::Hz,
    ),
    (
        "bigclarity:target_freq",
        n("Clarity frequency"),
        n("From here up, treble harmonics add brightness"),
        big_clarity::TARGET_FREQ,
        0.1,
        0.001,
        Unit::KHz,
    ),
    (
        "bigspace:width",
        n("Stereo width"),
        n("Opens the sides; 1.0 leaves it as it is. Raise it with care."),
        big_space::WIDTH,
        0.01,
        1.0,
        Unit::Times,
    ),
    (
        "bigspace:bass_keep_hz",
        n("Bass centre"),
        n("Below this frequency the bass stays in the centre, without widening"),
        big_space::BASS_KEEP_HZ,
        1.0,
        1.0,
        Unit::Hz,
    ),
    (
        "bigbass:loudness_db",
        n("Input gain"),
        n("Volume before the protection; careful with distortion"),
        big_bass::LOUDNESS_DB,
        0.5,
        1.0,
        Unit::Db,
    ),
    (
        "bigloud:ceiling_db",
        n("Output ceiling"),
        n("The highest level that reaches the output"),
        big_loud::CEILING_DB,
        0.1,
        1.0,
        Unit::Db,
    ),
    (
        "bigloud:release_ms",
        n("Protection release"),
        n("Shorter sounds denser and louder, longer sounds cleaner"),
        big_loud::RELEASE_MS,
        1.0,
        1.0,
        Unit::Ms,
    ),
];

fn detail(param: &str) -> Spec {
    let (param, title, subtitle, control, step, factor, unit) = *DETAILED
        .iter()
        .find(|detail| detail.0 == param)
        .expect("a detailed control");
    let (min, max) = (control.min * factor, control.max * factor);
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

/// The row of the detailed control `param`.
fn detail_row(controls: &Controls, param: &str) -> adw::PreferencesRow {
    value_row(&controls.slider(detail(param), gtk::Orientation::Horizontal, true))
}

/// The page's head: which device the settings apply to, which the label it
/// returns says, and Save as preset.
fn intro_group(presets: &Rc<Presets>) -> (adw::PreferencesGroup, gtk::Label) {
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
    (top, intro)
}

/// The way to the Equalizador page, with the label that says what the
/// equalizer plays.
fn equalizer_group() -> (adw::PreferencesGroup, gtk::Label) {
    let equalizer = gtk::Label::builder()
        .css_classes(["dim-label"])
        .valign(gtk::Align::Center)
        .build();
    let row = adw::ActionRow::builder()
        .title(tr("Equalizer"))
        .subtitle(tr(
            "Raises or lowers what is already in the music, in six bands",
        ))
        .activatable(true)
        .action_name("navigation.push")
        .action_target(&"equalizer".to_variant())
        .build();
    row.add_prefix(&icon_tile(&targets::equalizer_icon()));
    row.add_suffix(&equalizer);
    row.add_suffix(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    let group = adw::PreferencesGroup::new();
    group.add(&row);
    (group, equalizer)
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
    head_models: Rc<HeadModels>,
}

impl Advanced {
    pub fn new(
        controls: &Controls,
        presets: &Rc<Presets>,
        client: &Weak<Client>,
        updating: &Rc<Cell<bool>>,
    ) -> Self {
        let page = adw::PreferencesPage::new();
        let (top, intro) = intro_group(presets);
        page.add(&top);
        let group = |title: &str| adw::PreferencesGroup::builder().title(title).build();

        let bass = group(&tr("Bass boost"));
        bass.add(&detail_row(controls, "bigbass:target_freq"));
        bass.add(&switch_row(
            &controls.switch("bigbass:cut_dry_lows"),
            &tr("Filter original bass"),
            &tr("Removes the bass the speaker cannot play, after recreating it"),
        ));
        page.add(&bass);

        let clarity = group(&tr("Clarity"));
        clarity.add(&detail_row(controls, "bigclarity:target_freq"));
        page.add(&clarity);

        let stereo = group(&tr("Stereo"));
        stereo.add(&detail_row(controls, "bigspace:width"));
        stereo.add(&detail_row(controls, "bigspace:bass_keep_hz"));
        page.add(&stereo);

        let depth = group(&tr("Depth"));
        let head_models = HeadModels::new(client, updating);
        depth.add(&head_models.row);
        page.add(&depth);

        let (equalizer_group, equalizer) = equalizer_group();
        page.add(&equalizer_group);

        let protection = group(&tr("Volume and protection"));
        protection.add(&detail_row(controls, "bigbass:loudness_db"));
        let limiter = controls.switch("bigloud:limiter");
        protection.add(&switch_row(
            &limiter,
            &tr("Clipping protection"),
            &tr("Holds peaks before they distort"),
        ));
        let ceiling = detail_row(controls, "bigloud:ceiling_db");
        let release = detail_row(controls, "bigloud:release_ms");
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
            head_models,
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
        self.head_models.sync(state);
    }
}

fn set_bands(client: &Weak<Client>, button: &gtk::Button, gains: [f32; 6]) {
    for ((param, _, _), gain) in BANDS.iter().zip(gains) {
        send(client, button, Command::Set(param, f64::from(gain)));
    }
}

/// The Modelo de cabeça row: the bundled head models, the SOFA files
/// loaded, and, after a separator, "Load SOFA file…", which opens a file
/// dialog instead of being chosen.
struct HeadModels {
    row: adw::ComboRow,
    labels: gtk::StringList,
    /// The id of each model of the list, in order; the load item follows.
    ids: RefCell<Vec<String>>,
    /// The model in use, as the last state named it.
    current: RefCell<String>,
    /// A SOFA file is being loaded.
    loading: Cell<bool>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl HeadModels {
    fn new(client: &Weak<Client>, updating: &Rc<Cell<bool>>) -> Rc<Self> {
        let labels = gtk::StringList::new(&[]);
        let row = adw::ComboRow::builder()
            .title(tr("Head model (HRTF)"))
            .subtitle(head_model_subtitle())
            .model(&labels)
            .factory(&head_model_factory(None))
            .list_factory(&head_model_factory(Some(labels.clone())))
            .build();
        let models = Rc::new(HeadModels {
            row,
            labels,
            ids: RefCell::new(Vec::new()),
            current: RefCell::new(String::new()),
            loading: Cell::new(false),
            client: client.clone(),
            updating: updating.clone(),
        });
        let weak = Rc::downgrade(&models);
        models.row.connect_selected_notify(move |row| {
            let Some(models) = weak.upgrade() else {
                return;
            };
            if models.updating.get() {
                return;
            }
            let id = models.ids.borrow().get(row.selected() as usize).cloned();
            match id {
                Some(id) => {
                    row.set_subtitle(&head_model_subtitle());
                    send(&models.client, row, Command::HeadModel(id));
                }
                None => {
                    models.select_current();
                    models.load();
                }
            }
        });
        models
    }

    /// Show the models of `state`, the one in use selected; called with the
    /// shared `updating` flag set.
    fn sync(&self, state: &State) {
        let ids: Vec<String> = state.head_models.iter().map(|(id, _)| id.clone()).collect();
        if *self.ids.borrow() != ids {
            let mut labels: Vec<String> = state
                .head_models
                .iter()
                .map(|(id, name)| match id.as_str() {
                    "Neumann KU100" => tr("Neumann KU100 (default)"),
                    _ if id.starts_with("sofa:") => tr("Own file: {name}").replace("{name}", name),
                    _ => name.clone(),
                })
                .collect();
            labels.push(tr("Load SOFA file…"));
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.labels.splice(0, self.labels.n_items(), &labels);
            *self.ids.borrow_mut() = ids;
        }
        *self.current.borrow_mut() = state.head_model.clone();
        self.select_current();
    }

    fn select_current(&self) {
        let index = self
            .ids
            .borrow()
            .iter()
            .position(|id| *id == *self.current.borrow());
        if let Some(index) = index {
            let updating = self.updating.replace(true);
            self.row.set_selected(index as u32);
            self.updating.set(updating);
        }
    }

    /// Choose a SOFA file and make it the head model. The focus comes back
    /// to the row when the dialog closes; the subtitle says how it goes.
    fn load(self: &Rc<Self>) {
        let Some(window) = self.row.root().and_downcast::<gtk::Window>() else {
            return;
        };
        if self.loading.get() {
            return;
        }
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&tr("SOFA files")));
        filter.add_suffix("sofa");
        let dialog = crate::file_dialog(&tr("Load SOFA file"), &filter);
        let models = Rc::clone(self);
        glib::spawn_future_local(async move {
            let file = dialog.open_future(Some(&window)).await;
            models.row.grab_focus();
            if let Ok(file) = file {
                models.load_file(&file).await;
            }
        });
    }

    /// Have the daemon make SOFA file `file` the head model, and say how
    /// it went.
    async fn load_file(self: &Rc<Self>, file: &gio::File) {
        let shown = file
            .basename()
            .map(|name| name.display().to_string())
            .unwrap_or_default();
        // The daemon takes the file by its path.
        let Some(path) = file
            .path()
            .and_then(|path| path.to_str().map(str::to_string))
        else {
            return self.refuse(
                &tr("“{file}” is not a file on this computer. Choose a SOFA file saved here.")
                    .replace("{file}", &shown),
                &file.uri(),
            );
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        self.loading.set(true);
        self.tell(&tr("Building the head model from “{file}”…").replace("{file}", &shown));
        let loaded = client.load_head_model(&path).await;
        self.loading.set(false);
        self.row.set_subtitle(&head_model_subtitle());
        match loaded {
            Ok(_) => crate::announce(
                &self.row,
                &tr("Head model “{file}” in use").replace("{file}", &shown),
            ),
            Err(zbus::Error::FDO(error)) if matches!(*error, zbus::fdo::Error::InvalidArgs(_)) => {
                self.refuse(
                    &tr("“{file}” is not a SOFA file of head measurements BigSound can use.")
                        .replace("{file}", &shown),
                    &crate::cause(&zbus::Error::FDO(error)),
                );
            }
            Err(error) => crate::show_error(
                &self.row,
                &tr("Could not load the SOFA file"),
                &crate::cause(&error),
            ),
        }
    }

    /// Say the SOFA file chosen was not loaded, `body` saying why in words
    /// and `reason` as the daemon put it, and offer another.
    fn refuse(self: &Rc<Self>, body: &str, reason: &str) {
        let models = Rc::downgrade(self);
        crate::refuse_file(
            self.row.upcast_ref(),
            &tr("Could not load the SOFA file"),
            body,
            reason,
            move || {
                if let Some(models) = models.upgrade() {
                    models.load();
                }
            },
        );
    }

    /// Say `text` in the subtitle, which is markup, and to a screen reader.
    fn tell(&self, text: &str) {
        self.row.set_subtitle(&glib::markup_escape_text(text));
        crate::announce(&self.row, text);
    }
}

fn head_model_subtitle() -> String {
    tr("Measurements used in Natural and Intense. Changing it pauses the sound for a moment.")
}

/// The widgets of `item`: the model's name and, in the `listed` choices, a
/// check mark after it and a separator above it.
fn head_model_item(item: &gtk::ListItem, listed: bool) {
    let line = gtk::Box::builder().spacing(6).build();
    line.append(&gtk::Label::builder().xalign(0.0).hexpand(true).build());
    if !listed {
        item.set_child(Some(&line));
        return;
    }
    let check = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    item.bind_property("selected", &check, "opacity")
        .transform_to(|_, selected: bool| Some(f64::from(u8::from(selected))))
        .sync_create()
        .build();
    line.append(&check);
    let child = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    child.append(
        &gtk::Separator::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    child.append(&line);
    item.set_child(Some(&child));
}

/// The head models in full, so the row's subtitle wraps instead of the
/// model shortening; in the `list` of `labels`, a check mark on the model
/// in use and a separator above the last item, which loads a SOFA file.
fn head_model_factory(list: Option<gtk::StringList>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let listed = list.is_some();
    factory.connect_setup(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            head_model_item(item, listed);
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|text| text.string())
            .unwrap_or_default();
        item.set_accessible_label(&text);
        let Some(child) = item.child() else {
            return;
        };
        let line = match &list {
            Some(labels) => {
                let separator = child.first_child();
                if let Some(separator) = &separator {
                    separator.set_visible(item.position() + 1 == labels.n_items());
                }
                separator.and_then(|separator| separator.next_sibling())
            }
            None => Some(child),
        };
        if let Some(label) = line
            .and_then(|line| line.first_child())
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
    anchors.extend(big_eq::BAND_HZ.into_iter().zip(columns));
    anchors.push((AXIS_HZ.1, f64::from(area.width())));
    let height = f64::from(area.height());
    let (min, max) = (big_eq::GAIN_DB.min, big_eq::GAIN_DB.max);
    let y = |db: f64| {
        (track.0 + (track.1 - track.0) * (max - db) / (max - min)).clamp(1.0, height - 1.0)
    };
    let response = big_eq::Response::new(RATE, gains);
    let mut points = Vec::new();
    for pair in anchors.windows(2) {
        let ((f1, x1), (f2, x2)) = (pair[0], pair[1]);
        const STEPS: u32 = 24;
        for step in 0..STEPS {
            let t = f64::from(step) / f64::from(STEPS);
            let freq = f64::from(f1) * (f64::from(f2) / f64::from(f1)).powf(t);
            points.push((x1 + (x2 - x1) * t, y(response.db_at(freq as f32))));
        }
    }
    let (_, last) = anchors[anchors.len() - 1];
    points.push((last, y(response.db_at(AXIS_HZ.1))));
    Some(points)
}

/// The six bands in columns: the number, the vertical slider and the band's
/// frequency, with the typing hint across them and "0 dB" at the left.
fn band_grid(controls: &Controls) -> (gtk::Grid, Vec<Rc<Slider>>) {
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .row_spacing(8)
        .css_classes(["eq-bands"])
        .build();
    let mut sliders = Vec::new();
    for (column, (param, name, edge)) in BANDS.iter().enumerate() {
        let column = column as i32;
        let gain = big_eq::GAIN_DB;
        let mut spec = Spec::new(param, "", edge, gain.min, gain.max, 0.5, 1.0, Unit::Db);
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
    (grid, sliders)
}

/// Draw in `area`, `height` high, the 0 dB line and the curve the bands of
/// `scales` make together, filled down to the line.
fn draw_curve(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    height: i32,
    scales: &[gtk::Scale],
) {
    let gains =
        std::array::from_fn(|band| scales.get(band).map_or(0.0, |scale| scale.value() as f32));
    let Some(points) = curve(area, scales, gains) else {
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
}

impl Equalizer {
    pub fn new(controls: &Controls, client: &Weak<Client>) -> Rc<Self> {
        let (grid, sliders) = band_grid(controls);
        let equalizer = Rc::new(Equalizer {
            page: adw::PreferencesPage::new(),
            area: gtk::DrawingArea::builder()
                .hexpand(true)
                .can_target(false)
                .css_classes(["eq-curve"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
            legend: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .css_classes(["caption", "dim-label", "eq-legend"])
                .build(),
            flat: gtk::Button::with_label(&tr("Flat")),
            restore: gtk::Button::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name("edit-undo-symbolic")
                        .label(tr("Restore"))
                        .build(),
                )
                .build(),
            sliders,
        });
        equalizer.assemble(&grid);
        let scales: Vec<glib::WeakRef<gtk::Scale>> = equalizer
            .sliders
            .iter()
            .map(|slider| slider.scale.downgrade())
            .collect();
        equalizer.area.set_draw_func(move |area, cr, _, height| {
            let scales: Vec<gtk::Scale> =
                scales.iter().filter_map(|scale| scale.upgrade()).collect();
            draw_curve(area, cr, height, &scales);
        });
        equalizer.connect(client);
        equalizer
    }

    /// The bands of `grid` over the curve in one card, then the legend and
    /// the buttons.
    fn assemble(&self, grid: &gtk::Grid) {
        let overlay = gtk::Overlay::builder().child(&self.area).build();
        overlay.add_overlay(grid);
        overlay.set_measure_overlay(grid, true);
        let card = gtk::Box::builder()
            .css_classes(["card", "eq-card"])
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        card.append(&overlay);
        card.update_property(&[gtk::accessible::Property::Label(&tr("Equalizer bands"))]);
        let actions = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        actions.append(&self.flat);
        actions.append(&self.restore);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        column.append(&card);
        column.append(&self.legend);
        column.append(&actions);
        let group = adw::PreferencesGroup::new();
        group.add(&column);
        self.page.add(&group);
    }

    fn connect(self: &Rc<Self>, client: &Weak<Client>) {
        // Redrawn only when a band moves.
        for slider in &self.sliders {
            let weak = Rc::downgrade(self);
            slider.scale.connect_value_changed(move |_| {
                if let Some(equalizer) = weak.upgrade() {
                    equalizer.area.queue_draw();
                    equalizer.describe();
                }
            });
        }
        let flat = client.clone();
        self.flat
            .connect_clicked(move |button| set_bands(&flat, button, [0.0; 6]));
        let (weak, restore) = (Rc::downgrade(self), client.clone());
        self.restore.connect_clicked(move |button| {
            if let Some(gains) = weak.upgrade().and_then(|equalizer| equalizer.reference()) {
                set_bands(&restore, button, gains);
            }
        });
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
        let response = big_eq::Response::new(RATE, gains);
        let (mut low, mut high) = (f64::MAX, f64::MIN);
        let steps = 400;
        for step in 0..=steps {
            let t = f64::from(step) / f64::from(steps);
            let freq = f64::from(AXIS_HZ.0) * (f64::from(AXIS_HZ.1) / f64::from(AXIS_HZ.0)).powf(t);
            let db = response.db_at(freq as f32);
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
            found.push(target.profile);
            for (param, _, _, control, step, factor, _) in DETAILED {
                let (min, max) = (control.min * factor, control.max * factor);
                let shown = profile["params"][param].as_f64().unwrap() * factor;
                let steps = (shown - min) / step;
                assert!((min..=max).contains(&shown), "{name} {param}");
                assert!((steps - steps.round()).abs() < 1e-6, "{name} {param}");
            }
        }
        found.sort_unstable();
        let mut profiles = targets::TARGETS.map(|target| target.profile);
        profiles.sort_unstable();
        assert_eq!(found, profiles);
    }
}
