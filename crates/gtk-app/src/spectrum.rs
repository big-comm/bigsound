//! Ouvir's spectrum: low bars in a neutral tone, one per band of what the
//! output in use plays, over its level meter. At rest the bars lie flat.
//!
//! It draws only when a reading of the bands changes what it shows: the bars
//! rise at once and fall a little at each reading, and nothing runs between
//! readings.
use bigsound_audio::SPECTRUM_BANDS;
use gtk::glib;
use gtk::gsk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::Cell;

/// How far under the loudest band a bar still shows, in dB: what music
/// spends across the bands, so the shape moves.
const RANGE_DB: f32 = 36.0;
/// No bar rises for a band quieter than this, so near silence lies flat.
const QUIETEST_DB: f32 = -80.0;
/// How far a bar falls at each reading, about 25 a second.
const FALL_DB: f32 = 2.5;
/// A bar at rest, and the least a bar shows while sound plays: a share of
/// the height.
const REST: f32 = 0.08;
const LEAST: f32 = 0.1;
const GAP: f32 = 3.0;
const HEIGHT: i32 = 40;

/// Band levels as shown: each rises to a new reading at once and falls
/// [`FALL_DB`] at a time; whether anything changed.
pub fn settle(shown: &mut [f32; SPECTRUM_BANDS], bands: &[f32; SPECTRUM_BANDS]) -> bool {
    let mut changed = false;
    for (shown, band) in shown.iter_mut().zip(bands) {
        let next = band.max(*shown - FALL_DB);
        changed |= (next - *shown).abs() > f32::EPSILON;
        *shown = next;
    }
    changed
}

/// The share of the height a band at `db` takes when the loudest is at
/// `top`: the shape of what plays shows at any volume, and the meter under
/// it says how loud.
fn height_of(db: f32, top: f32) -> f32 {
    let floor = (top - RANGE_DB).max(QUIETEST_DB);
    if top <= floor {
        return LEAST;
    }
    LEAST + (1.0 - LEAST) * ((db - floor) / (top - floor)).clamp(0.0, 1.0)
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Spectrum {
        /// The bands shown; `None` at rest.
        pub(super) shown: Cell<Option<[f32; SPECTRUM_BANDS]>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Spectrum {
        const NAME: &'static str = "BigSoundSpectrum";
        type Type = super::Spectrum;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("spectrum");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Spectrum {}

    impl WidgetImpl for Spectrum {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = match orientation {
                gtk::Orientation::Horizontal => SPECTRUM_BANDS as i32 * 4,
                _ => HEIGHT,
            };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let color = widget.color();
            let bands = SPECTRUM_BANDS as f32;
            let bar = ((width - GAP * (bands - 1.0)) / bands).max(1.0);
            let shown = self.shown.get();
            let top = shown.map_or(QUIETEST_DB, |shown| {
                shown.iter().copied().fold(f32::MIN, f32::max)
            });
            for index in 0..SPECTRUM_BANDS {
                let share = shown.map_or(REST, |shown| height_of(shown[index], top));
                let tall = (height * share).max(2.0);
                let rect =
                    gtk::graphene::Rect::new(index as f32 * (bar + GAP), height - tall, bar, tall);
                let corner =
                    gtk::graphene::Size::new(3.0_f32.min(bar / 2.0), 3.0_f32.min(tall / 2.0));
                let zero = gtk::graphene::Size::zero();
                snapshot
                    .push_rounded_clip(&gsk::RoundedRect::new(rect, corner, corner, zero, zero));
                snapshot.append_color(&color, &rect);
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    /// See the module's documentation.
    pub struct Spectrum(ObjectSubclass<imp::Spectrum>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Spectrum {
    /// A spectrum at rest, named `label` for a screen reader.
    pub fn new(label: &str) -> Self {
        let spectrum: Spectrum = glib::Object::new();
        spectrum.update_property(&[gtk::accessible::Property::Label(label)]);
        spectrum
    }

    /// A reading of the bands, in dBFS.
    pub fn take(&self, bands: &[f32; SPECTRUM_BANDS]) {
        let imp = self.imp();
        let mut shown = imp
            .shown
            .get()
            .unwrap_or([bigsound_audio::SPECTRUM_FLOOR_DB; SPECTRUM_BANDS]);
        let rested = imp.shown.get().is_none();
        if settle(&mut shown, bands) || rested {
            imp.shown.set(Some(shown));
            self.queue_draw();
        }
    }

    /// No sound: the bars lie flat.
    pub fn rest(&self) {
        if self.imp().shown.take().is_some() {
            self.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The loudest band is the tallest bar whatever its level, a band
    /// 36 dB under it the lowest, nothing under −80 dB rises, and near
    /// silence lies flat.
    #[test]
    fn heights_follow_the_loudest() {
        for top in [-10.0, -20.0] {
            assert_eq!(height_of(top, top), 1.0);
            assert_eq!(height_of(top - RANGE_DB, top), LEAST);
            let half = height_of(top - RANGE_DB / 2.0, top);
            assert!(
                (half - (LEAST + (1.0 - LEAST) / 2.0)).abs() < 1e-6,
                "{half}"
            );
        }
        assert_eq!(height_of(-80.0, -80.0), LEAST);
        assert_eq!(height_of(-90.0, -85.0), LEAST);
    }
}
