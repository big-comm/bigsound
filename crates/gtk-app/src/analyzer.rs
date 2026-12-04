//! The analyzer under "Details" on Listen and Speak, drawn as the noise reducer's old
//! one: "Now / Peak" in dB, the level bar with its ruler from −50 to
//! −10 dB, a bar per band of the spectrum with the peak it held, the grid
//! every 20 dB and the frequencies under it. Colors are the meter's zones.
//!
//! Like the meter it draws only when a reading changes what it shows, and
//! a peak held falls as readings come.
use crate::controls::{Unit, decimal, text, with_unit};
use crate::meter::{FLOOR_DB, Reading, Shown, Zone, fraction};
use crate::tr;
use bigsound_audio::{SPECTRUM_BANDS, SPECTRUM_FLOOR_DB, SPECTRUM_HIGH_HZ, SPECTRUM_LOW_HZ};
use gtk::gsk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, pango};
use std::cell::{Cell, RefCell};
use std::time::Instant;

const PAD: f32 = 12.0;
/// The readout's column and the top row's height.
const READOUT: f32 = 200.0;
const TOP: f32 = 44.0;
const TRACK: f32 = 10.0;
/// The grid's labels at the right of the bars, and the frequencies under.
const GRID: f32 = 34.0;
const AXIS: f32 = 22.0;
const GAP: f32 = 4.0;
const HEIGHT: i32 = 200;
/// Where the zones the meter's words name begin, along the bars.
const MID_DB: f64 = -9.0;
const HIGH_DB: f64 = -3.0;
const RULER: [f64; 5] = [-50.0, -40.0, -30.0, -20.0, -10.0];
const GRID_DB: [f64; 3] = [-20.0, -40.0, -60.0];
const FREQUENCIES: [f32; 5] = [60.0, 250.0, 1_000.0, 4_000.0, 10_500.0];

/// A frequency as the axis writes it: "250 Hz", "10,5 kHz".
fn frequency_text(hz: f32) -> String {
    if hz < 1_000.0 {
        return text(f64::from(hz), Unit::Hz);
    }
    let khz = f64::from(hz) / 1_000.0;
    let digits = usize::from(khz.fract() != 0.0);
    with_unit(&decimal(khz, digits), Unit::KHz)
}

/// Where `hz` falls along the bars, 0 to 1.
fn frequency_fraction(hz: f32) -> f32 {
    (hz / SPECTRUM_LOW_HZ).ln() / (SPECTRUM_HIGH_HZ / SPECTRUM_LOW_HZ).ln()
}

/// How far a band falls at each reading, in dB: about 25 a second.
const FALL_DB: f32 = 2.5;

/// Band levels as shown: each rises to a new reading at once and falls
/// [`FALL_DB`] at a time; whether anything changed.
fn settle(shown: &mut [f32; SPECTRUM_BANDS], bands: &[f32; SPECTRUM_BANDS]) -> bool {
    let mut changed = false;
    for (shown, band) in shown.iter_mut().zip(bands) {
        let next = band.max(*shown - FALL_DB);
        changed |= (next - *shown).abs() > f32::EPSILON;
        *shown = next;
    }
    changed
}

/// A band level in dBFS as the linear peak [`Reading`] takes.
fn linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Analyzer {
        /// Children never drawn, whose CSS color is each zone's.
        pub(super) swatches: RefCell<Vec<gtk::Box>>,
        pub(super) level: Cell<Option<Reading>>,
        pub(super) bands: Cell<Option<[f32; SPECTRUM_BANDS]>>,
        pub(super) peaks: RefCell<Vec<Reading>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Analyzer {
        const NAME: &'static str = "BigSoundAnalyzer";
        type Type = super::Analyzer;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("analyzer");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Analyzer {
        fn constructed(&self) {
            self.parent_constructed();
            let analyzer = self.obj();
            let swatches = ["good", "mid", "high", "peak"].map(|class| {
                let swatch = gtk::Box::builder()
                    .css_classes([class])
                    .can_target(false)
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build();
                swatch.set_parent(&*analyzer);
                swatch
            });
            self.swatches.replace(swatches.to_vec());
        }

        fn dispose(&self) {
            for swatch in self.swatches.take() {
                swatch.unparent();
            }
        }
    }

    impl WidgetImpl for Analyzer {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = match orientation {
                gtk::Orientation::Horizontal => 360,
                _ => HEIGHT,
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, _width: i32, _height: i32, _baseline: i32) {
            for swatch in self.swatches.borrow().iter() {
                swatch.size_allocate(&gtk::Allocation::new(0, 0, 0, 0), -1);
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let now = Instant::now();
            let level = self.level.get().map(|reading| reading.shown(now));
            self.readout(snapshot, level);
            self.level_bar(snapshot, level);
            self.bars(snapshot, now);
            self.axis(snapshot);
        }
    }

    impl Analyzer {
        /// A zone's color: `good`, `mid`, `high` or the peak's tick.
        fn color(&self, index: usize) -> gtk::gdk::RGBA {
            let foreground = self.obj().color();
            self.swatches
                .borrow()
                .get(index)
                .map_or(foreground, WidgetExt::color)
        }

        fn zone_color(&self, db: f64) -> gtk::gdk::RGBA {
            self.color(match Zone::of(db) {
                Zone::TooLoud => 2,
                Zone::AlmostTooLoud => 1,
                Zone::Low | Zone::Good => 0,
            })
        }

        /// `text` at `x`, `y`, in `color`, `size` times the font, bold when
        /// `bold`, centered on `x` when `centered`; its width.
        fn write(
            &self,
            snapshot: &gtk::Snapshot,
            at: (f32, f32),
            shown: (&str, f32, bool),
            color: &gtk::gdk::RGBA,
            centered: bool,
        ) -> f32 {
            let (text, size, bold) = shown;
            let layout = self.obj().create_pango_layout(Some(text));
            let mut font = layout
                .context()
                .font_description()
                .unwrap_or_else(pango::FontDescription::new);
            font.set_size((font.size() as f32 * size) as i32);
            if bold {
                font.set_weight(pango::Weight::Bold);
            }
            layout.set_font_description(Some(&font));
            let width = layout.pixel_size().0 as f32;
            let x = if centered { at.0 - width / 2.0 } else { at.0 };
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x, at.1));
            snapshot.append_layout(&layout, color);
            snapshot.restore();
            width
        }

        /// "Now / Peak" and the two numbers.
        fn readout(&self, snapshot: &gtk::Snapshot, level: Option<Shown>) {
            let foreground = self.obj().color();
            let dim = foreground.with_alpha(foreground.alpha() * 0.6);
            self.write(
                snapshot,
                (PAD, PAD - 2.0),
                (&tr("Now / Peak"), 0.8, true),
                &dim,
                false,
            );
            let Some(level) = level else {
                self.write(
                    snapshot,
                    (PAD, PAD + 14.0),
                    ("— | — dB", 1.25, true),
                    &dim,
                    false,
                );
                return;
            };
            let now = decimal(level.level_db, 1);
            let color = self.zone_color(level.level_db);
            let width = self.write(
                snapshot,
                (PAD, PAD + 14.0),
                (&now, 1.25, true),
                &color,
                false,
            );
            let held = format!("| {}", with_unit(&decimal(level.held_db, 1), Unit::Db));
            self.write(
                snapshot,
                (PAD + width + 8.0, PAD + 14.0),
                (&held, 1.25, true),
                &dim,
                false,
            );
        }

        /// The level bar in its zones, its fill, the peak's tick and the ruler.
        fn level_bar(&self, snapshot: &gtk::Snapshot, level: Option<Shown>) {
            let width = self.obj().width() as f32;
            let (x, length) = (READOUT, (width - READOUT - PAD).max(0.0));
            let y = PAD + 2.0;
            let rounded = |rect: graphene::Rect| gsk::RoundedRect::from_rect(rect, TRACK / 2.0);
            let track = graphene::Rect::new(x, y, length, TRACK);
            snapshot.push_rounded_clip(&rounded(track));
            for (from, to) in [(FLOOR_DB, MID_DB), (MID_DB, HIGH_DB), (HIGH_DB, 0.0)] {
                let start = x + length * fraction(from);
                let part =
                    graphene::Rect::new(start, y, length * (fraction(to) - fraction(from)), TRACK);
                let color = self.zone_color(to - 0.1);
                snapshot.append_color(&color.with_alpha(0.18), &part);
                if let Some(level) = level.filter(|level| level.level_db > from) {
                    let end = x + length * fraction(level.level_db.min(to));
                    snapshot
                        .append_color(&color, &graphene::Rect::new(start, y, end - start, TRACK));
                }
            }
            snapshot.pop();
            let foreground = self.obj().color();
            if let Some(level) = level {
                let at = x + length * fraction(level.held_db) - 1.0;
                let color = if level.clipped {
                    self.color(2)
                } else {
                    self.color(3)
                };
                snapshot.append_color(&color, &graphene::Rect::new(at, y - 4.0, 2.0, TRACK + 8.0));
            }
            let dim = foreground.with_alpha(foreground.alpha() * 0.55);
            for db in RULER {
                let at = x + length * fraction(db);
                snapshot.append_color(&dim, &graphene::Rect::new(at, y + TRACK + 2.0, 1.0, 4.0));
                self.write(
                    snapshot,
                    (at, y + TRACK + 6.0),
                    (&decimal(db, 0), 0.75, false),
                    &dim,
                    true,
                );
            }
        }

        /// The bars with the peak each held, over the grid.
        fn bars(&self, snapshot: &gtk::Snapshot, now: Instant) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let (top, bottom) = (PAD + TOP, height - AXIS - PAD / 2.0);
            let (left, right) = (PAD, width - PAD - GRID);
            let tall = (bottom - top).max(0.0);
            let bands = SPECTRUM_BANDS as f32;
            let bar = ((right - left - GAP * (bands - 1.0)) / bands).max(1.0);
            let shown = self.bands.get();
            let peaks = self.peaks.borrow();
            let y_of = |db: f64| bottom - tall * fraction(db);
            for index in 0..SPECTRUM_BANDS {
                let x = left + index as f32 * (bar + GAP);
                for (from, to) in [(FLOOR_DB, MID_DB), (MID_DB, HIGH_DB), (HIGH_DB, 0.0)] {
                    let part = graphene::Rect::new(x, y_of(to), bar, y_of(from) - y_of(to));
                    let color = self.zone_color(to - 0.1);
                    snapshot.append_color(&color.with_alpha(0.12), &part);
                    let level = shown.map_or(FLOOR_DB, |shown| f64::from(shown[index]));
                    if level > from {
                        let end = y_of(level.min(to));
                        snapshot.append_color(
                            &color,
                            &graphene::Rect::new(x, end, bar, y_of(from) - end),
                        );
                    }
                }
                if let Some(peak) = peaks.get(index).map(|peak| peak.shown(now)) {
                    let y = y_of(peak.held_db) - 1.0;
                    snapshot.append_color(&self.color(3), &graphene::Rect::new(x, y, bar, 2.0));
                }
            }
            let foreground = widget.color();
            let dim = foreground.with_alpha(foreground.alpha() * 0.55);
            for db in GRID_DB {
                let y = y_of(db);
                self.write(
                    snapshot,
                    (right + 8.0, y - 7.0),
                    (&decimal(db, 0), 0.75, false),
                    &dim,
                    false,
                );
            }
        }

        /// The frequencies under the bars.
        fn axis(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let (left, right) = (PAD, width - PAD - GRID);
            let foreground = widget.color();
            let dim = foreground.with_alpha(foreground.alpha() * 0.55);
            let y = height - AXIS;
            for hz in FREQUENCIES {
                let at = left + (right - left) * frequency_fraction(hz);
                let label = frequency_text(hz);
                let half = widget.create_pango_layout(Some(&label)).pixel_size().0 as f32 * 0.375;
                let x = at.clamp(left + half, right - half);
                self.write(snapshot, (x, y), (&label, 0.75, false), &dim, true);
            }
        }
    }
}

glib::wrapper! {
    /// See the module's documentation.
    pub struct Analyzer(ObjectSubclass<imp::Analyzer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Analyzer {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Analyzer {
    /// A reading of the level, as a linear peak.
    pub fn take_level(&self, peak: f32) {
        let now = Instant::now();
        let imp = self.imp();
        let reading = match imp.level.get() {
            Some(mut reading) => {
                reading.take(peak, now);
                reading
            }
            None => Reading::first(peak, now),
        };
        let before = imp
            .level
            .replace(Some(reading))
            .map(|before| before.shown(now));
        if before != Some(reading.shown(now)) {
            self.describe(reading.shown(now));
            self.queue_draw();
        }
    }

    /// A reading of the bands, in dBFS.
    pub fn take_bands(&self, bands: &[f32; SPECTRUM_BANDS]) {
        let now = Instant::now();
        let imp = self.imp();
        let mut shown = imp
            .bands
            .get()
            .unwrap_or([SPECTRUM_FLOOR_DB; SPECTRUM_BANDS]);
        let mut changed = settle(&mut shown, bands) || imp.bands.get().is_none();
        imp.bands.set(Some(shown));
        let mut peaks = imp.peaks.borrow_mut();
        if peaks.len() != SPECTRUM_BANDS {
            *peaks = bands
                .iter()
                .map(|db| Reading::first(linear(*db), now))
                .collect();
            changed = true;
        }
        for (peak, db) in peaks.iter_mut().zip(bands) {
            let before = peak.shown(now).held_db;
            peak.take(linear(*db), now);
            changed |= (peak.shown(now).held_db - before).abs() > 0.05;
        }
        drop(peaks);
        if changed {
            self.queue_draw();
        }
    }

    /// No sound: nothing to show.
    pub fn rest(&self) {
        let imp = self.imp();
        let had = imp.level.take().is_some() | imp.bands.take().is_some();
        imp.peaks.borrow_mut().clear();
        if had {
            self.update_property(&[gtk::accessible::Property::Description(&tr("No sound"))]);
            self.queue_draw();
        }
    }

    /// The numbers a screen reader reads.
    fn describe(&self, level: Shown) {
        let said = tr("Now {now} dB, peak {peak} dB")
            .replace("{now}", &decimal(level.level_db, 1))
            .replace("{peak}", &decimal(level.held_db, 1));
        self.update_property(&[gtk::accessible::Property::Description(&said)]);
    }
}

/// "Details", closed at first, and the analyzer it reveals under it.
pub struct Details {
    pub button: gtk::ToggleButton,
    pub revealer: gtk::Revealer,
    pub analyzer: Analyzer,
}

impl Details {
    /// The analyzer named `name` for a screen reader.
    pub fn new(name: &str) -> Self {
        let analyzer = Analyzer::default();
        analyzer.update_property(&[gtk::accessible::Property::Label(name)]);
        let revealer = gtk::Revealer::builder().child(&analyzer).build();
        let content = gtk::Box::builder().spacing(4).build();
        content.append(&gtk::Label::new(Some(&tr("Details"))));
        let icon = gtk::Image::builder()
            .icon_name("pan-down-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        content.append(&icon);
        let button = gtk::ToggleButton::builder()
            .child(&content)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "listen-details"])
            .build();
        let (revealer_ref, analyzer_ref) = (revealer.downgrade(), analyzer.downgrade());
        button.connect_toggled(move |button| {
            let (Some(revealer), Some(analyzer)) = (revealer_ref.upgrade(), analyzer_ref.upgrade())
            else {
                return;
            };
            let open = button.is_active();
            revealer.set_reveal_child(open);
            if !open {
                analyzer.rest();
            }
            icon.set_icon_name(Some(if open {
                "pan-up-symbolic"
            } else {
                "pan-down-symbolic"
            }));
            name_details(button);
        });
        name_details(&button);
        Details {
            button,
            revealer,
            analyzer,
        }
    }

    /// Whether the analyzer shows, and so takes readings.
    pub fn open(&self) -> bool {
        self.revealer.reveals_child()
    }

    /// The `meter` with "Details" at the end of its line.
    pub fn beside(&self, meter: &impl IsA<gtk::Widget>) -> gtk::Box {
        meter.set_hexpand(true);
        let line = gtk::Box::builder().spacing(8).build();
        line.append(meter);
        line.append(&self.button);
        line
    }
}

/// Name "Details" after what it does now, open or closed.
fn name_details(button: &gtk::ToggleButton) {
    let open = button.is_active();
    button.update_property(&[gtk::accessible::Property::Label(&if open {
        tr("Hide the analyzer's details")
    } else {
        tr("Show the analyzer's details: dB, ruler and frequencies")
    })]);
    button.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_audio::spectrum_band_hz;

    /// The axis of the old analyzer: 60 Hz at the left end, 10.5 kHz at the
    /// right, 1 kHz a little past the middle of a log scale.
    #[test]
    fn frequencies_on_a_log_axis() {
        assert_eq!(frequency_fraction(SPECTRUM_LOW_HZ), 0.0);
        assert!((frequency_fraction(SPECTRUM_HIGH_HZ) - 1.0).abs() < 1e-6);
        let middle = frequency_fraction(1_000.0);
        assert!(middle > 0.5 && middle < 0.6, "{middle}");
        let (low, high) = spectrum_band_hz(15);
        let at = frequency_fraction((low * high).sqrt());
        assert!((at - 15.5 / 30.0).abs() < 1e-3, "band 15 centered at {at}");
    }

    #[test]
    fn bars_rise_then_fall() {
        let mut shown = [-60.0; SPECTRUM_BANDS];
        let mut loud = [-60.0; SPECTRUM_BANDS];
        loud[3] = -20.0;
        assert!(settle(&mut shown, &loud));
        assert_eq!(shown[3], -20.0);
        let quiet = [-60.0; SPECTRUM_BANDS];
        assert!(settle(&mut shown, &quiet));
        assert_eq!(shown[3], -20.0 - FALL_DB);
        for _ in 0..40 {
            settle(&mut shown, &quiet);
        }
        assert_eq!(shown, quiet);
        assert!(
            !settle(&mut shown, &quiet),
            "a steady reading draws nothing"
        );
    }

    #[test]
    fn zone_edges_match_the_meter() {
        assert_eq!(Zone::of(MID_DB), Zone::Good);
        assert_eq!(Zone::of(HIGH_DB), Zone::AlmostTooLoud);
    }
}
