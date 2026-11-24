//! The level meter every page draws a device's or a program's sound with:
//! a slim track filled in the color of its zone, a thin tick at the peak
//! that holds for a while and turns red after the sound reached full
//! scale, and the word that says what the level means. At rest the track
//! is empty and the word is the owner's ("Nada tocando").
//!
//! It draws only when a reading changes what it shows, and runs no timer:
//! readings arrive while the owner meters the node, the tick falls as they
//! come, and once it rests on the level a silent reading changes nothing.
use crate::tr;
use bigsound_audio::{CLIP_LEVEL, peak_dbfs};
use gtk::glib;
use gtk::gsk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// The bottom of the scale: quieter than this draws nothing.
pub(crate) const FLOOR_DB: f64 = -60.0;
/// How long the tick stays at a peak before it falls.
const HOLD: Duration = Duration::from_secs(2);
const FALL_DB_PER_SECOND: f64 = 20.0;
/// How far the tick reaches above and below the track.
const OVERHANG: i32 = 4;
const TICK_WIDTH: f32 = 2.0;
/// Between the track and the word: beside it, or above it.
const GAP: i32 = 12;
const GAP_UNDER: i32 = 6;
const MIN_TRACK: i32 = 40;

/// Where the meter sits: a program's row, a card of Início, or a page of
/// its own. Each has its own thickness and puts the word beside the track,
/// or under it on a card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    Row,
    #[default]
    Card,
    Page,
}

impl Size {
    fn thickness(self) -> i32 {
        match self {
            Size::Row => 4,
            Size::Card => 6,
            Size::Page => 10,
        }
    }

    fn class(self) -> &'static str {
        match self {
            Size::Row => "size-row",
            Size::Card => "size-card",
            Size::Page => "size-page",
        }
    }
}

/// What the held level means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Zone {
    Low,
    Good,
    AlmostTooLoud,
    TooLoud,
}

impl Zone {
    pub(crate) fn of(held_db: f64) -> Self {
        if held_db > -3.0 {
            Zone::TooLoud
        } else if held_db > -9.0 {
            Zone::AlmostTooLoud
        } else if held_db < -42.0 {
            Zone::Low
        } else {
            Zone::Good
        }
    }

    pub(crate) fn word(self) -> String {
        tr(match self {
            Zone::Low => "Low",
            Zone::Good => "Good level",
            Zone::AlmostTooLoud => "Almost too loud",
            Zone::TooLoud => "Too loud",
        })
    }

    /// The CSS class that colors the fill and the word.
    pub(crate) fn class(self) -> &'static str {
        match self {
            Zone::Low => "low",
            Zone::Good => "good",
            Zone::AlmostTooLoud => "mid",
            Zone::TooLoud => "high",
        }
    }
}

const ZONES: [Zone; 4] = [Zone::Low, Zone::Good, Zone::AlmostTooLoud, Zone::TooLoud];

/// What the meter shows, from the readings so far.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shown {
    pub(crate) level_db: f64,
    pub(crate) held_db: f64,
    pub(crate) clipped: bool,
    pub(crate) zone: Zone,
}

/// The readings and the peak they hold. `None` at rest.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reading {
    level_db: f64,
    /// The peak held, from `held_at` on, before it falls.
    peak_db: f64,
    held_at: Instant,
    clipped: bool,
}

impl Reading {
    pub(crate) fn first(peak: f32, now: Instant) -> Self {
        let level_db = level_db(peak);
        Reading {
            level_db,
            peak_db: level_db,
            held_at: now,
            clipped: peak >= CLIP_LEVEL,
        }
    }

    /// Where the tick is at `now`: the peak until [`HOLD`] passed, then
    /// falling, never below the level.
    fn held_db(&self, now: Instant) -> f64 {
        let falling = now
            .saturating_duration_since(self.held_at)
            .saturating_sub(HOLD);
        (self.peak_db - FALL_DB_PER_SECOND * falling.as_secs_f64()).max(self.level_db)
    }

    /// Take the reading `peak`, a linear peak, at `now`. One at or above
    /// the tick is held from now, and it alone decides the clip's red: a
    /// tick that fell onto the level rides it.
    pub(crate) fn take(&mut self, peak: f32, now: Instant) {
        self.level_db = level_db(peak);
        if self.level_db >= self.held_db(now) {
            self.peak_db = self.level_db;
            self.held_at = now;
            self.clipped = peak >= CLIP_LEVEL;
        }
    }

    pub(crate) fn shown(&self, now: Instant) -> Shown {
        let held_db = self.held_db(now);
        Shown {
            level_db: self.level_db,
            held_db,
            clipped: self.clipped,
            zone: Zone::of(held_db),
        }
    }
}

/// A linear peak in dB, from [`FLOOR_DB`] up.
fn level_db(peak: f32) -> f64 {
    f64::from(peak_dbfs(peak)).max(FLOOR_DB)
}

/// Where `db` falls along the track, 0 to 1.
pub(crate) fn fraction(db: f64) -> f32 {
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0) as f32
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Meter {
        pub(super) size: Cell<Size>,
        pub(super) word: RefCell<Option<gtk::Label>>,
        /// Children never drawn, whose CSS color is the fill's and the
        /// clipped tick's.
        pub(super) fill: RefCell<Option<gtk::Box>>,
        pub(super) clip: RefCell<Option<gtk::Box>>,
        pub(super) reading: Cell<Option<Reading>>,
        pub(super) shown: Cell<Option<Shown>>,
        /// The word at rest.
        pub(super) rest: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Meter {
        const NAME: &'static str = "BigSoundLevelMeter";
        type Type = super::Meter;
        type ParentType = gtk::Widget;
        // GTK exposes a value to AT-SPI only from an accessible range.
        type Interfaces = (gtk::AccessibleRange,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("levelmeter");
            class.set_accessible_role(gtk::AccessibleRole::Meter);
        }
    }

    impl ObjectImpl for Meter {
        fn constructed(&self) {
            self.parent_constructed();
            let meter = self.obj();
            let swatch = |class: &str| {
                let swatch = gtk::Box::builder()
                    .css_classes([class])
                    .can_target(false)
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build();
                swatch.set_parent(&*meter);
                swatch
            };
            self.fill.replace(Some(swatch("fill")));
            self.clip.replace(Some(swatch("clip")));
            // The meter's value text already says the word.
            let word = gtk::Label::builder()
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            word.set_parent(&*meter);
            self.word.replace(Some(word));
            meter.update_property(&[
                gtk::accessible::Property::ValueMin(FLOOR_DB),
                gtk::accessible::Property::ValueMax(0.0),
            ]);
        }

        fn dispose(&self) {
            for child in [
                self.word.take().map(Cast::upcast::<gtk::Widget>),
                self.fill.take().map(Cast::upcast),
                self.clip.take().map(Cast::upcast),
            ]
            .into_iter()
            .flatten()
            {
                child.unparent();
            }
        }
    }

    impl AccessibleImpl for Meter {}

    impl AccessibleRangeImpl for Meter {
        /// A meter shows a level; nobody sets one.
        fn set_current_value(&self, _value: f64) -> bool {
            false
        }
    }

    impl WidgetImpl for Meter {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let band = self.size.get().thickness() + 2 * OVERHANG;
            let (word_width, word_height) = self.word_size();
            let size = match (self.size.get(), orientation) {
                (Size::Card, gtk::Orientation::Horizontal) => MIN_TRACK.max(word_width),
                (Size::Card, _) => band + GAP_UNDER + word_height,
                (_, gtk::Orientation::Horizontal) => MIN_TRACK + GAP + word_width,
                (_, _) => band.max(word_height),
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let (word_width, word_height) = self.word_size();
            let band = self.size.get().thickness() + 2 * OVERHANG;
            if let Some(word) = self.word.borrow().as_ref() {
                let place = match self.size.get() {
                    Size::Card => gtk::Allocation::new(0, band + GAP_UNDER, width, word_height),
                    _ => gtk::Allocation::new(
                        width - word_width,
                        (height - word_height) / 2,
                        word_width,
                        word_height,
                    ),
                };
                word.size_allocate(&place, -1);
            }
            for swatch in [&self.fill, &self.clip] {
                if let Some(swatch) = swatch.borrow().as_ref() {
                    swatch.size_allocate(&gtk::Allocation::new(0, 0, 0, 0), -1);
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let meter = self.obj();
            let track = self.track();
            let radius = track.height() / 2.0;
            let foreground = meter.color();
            let groove = foreground.with_alpha(foreground.alpha() * 0.1);
            let rounded = |rect: gtk::graphene::Rect| gsk::RoundedRect::from_rect(rect, radius);
            snapshot.push_rounded_clip(&rounded(track));
            snapshot.append_color(&groove, &track);
            snapshot.pop();
            if let Some(shown) = self.shown.get() {
                let filled = track.width() * fraction(shown.level_db);
                if filled > 0.0 {
                    let fill =
                        gtk::graphene::Rect::new(track.x(), track.y(), filled, track.height());
                    let color = self.fill.borrow().as_ref().map(WidgetExt::color);
                    snapshot.push_rounded_clip(&rounded(fill));
                    snapshot.append_color(&color.unwrap_or(foreground), &fill);
                    snapshot.pop();
                }
                let x = track.x() + track.width() * fraction(shown.held_db) - TICK_WIDTH / 2.0;
                let tick = gtk::graphene::Rect::new(
                    x.clamp(track.x(), track.x() + track.width() - TICK_WIDTH),
                    track.y() - OVERHANG as f32,
                    TICK_WIDTH,
                    track.height() + 2.0 * OVERHANG as f32,
                );
                let color = if shown.clipped {
                    self.clip
                        .borrow()
                        .as_ref()
                        .map_or(foreground, WidgetExt::color)
                } else {
                    foreground.with_alpha(foreground.alpha() * 0.55)
                };
                snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(tick, TICK_WIDTH / 2.0));
                snapshot.append_color(&color, &tick);
                snapshot.pop();
            }
            if let Some(word) = self.word.borrow().as_ref() {
                meter.snapshot_child(word, snapshot);
            }
        }
    }

    impl Meter {
        /// The word's room: as wide as the widest word it can say, so the
        /// track keeps its length as the word changes.
        fn word_size(&self) -> (i32, i32) {
            let word = self.word.borrow();
            let Some(word) = word.as_ref() else {
                return (0, 0);
            };
            let rest = self.rest.borrow();
            let width = ZONES
                .iter()
                .map(|zone| zone.word())
                .chain(std::iter::once(rest.clone()))
                .map(|text| word.create_pango_layout(Some(&text)).pixel_size().0)
                .max()
                .unwrap_or_default();
            let (_, height, _, _) = word.measure(gtk::Orientation::Vertical, -1);
            (width, height)
        }

        /// The track's rectangle, without the tick's overhang.
        fn track(&self) -> gtk::graphene::Rect {
            let meter = self.obj();
            let (width, height) = (meter.width(), meter.height());
            let thickness = self.size.get().thickness();
            let (length, top) = match self.size.get() {
                Size::Card => (width, OVERHANG),
                _ => (width - self.word_size().0 - GAP, (height - thickness) / 2),
            };
            gtk::graphene::Rect::new(0.0, top as f32, length.max(0) as f32, thickness as f32)
        }
    }
}

glib::wrapper! {
    /// See the module's documentation.
    pub struct Meter(ObjectSubclass<imp::Meter>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleRange, gtk::Buildable, gtk::ConstraintTarget;
}

impl Meter {
    /// A meter of `size` at rest, saying `rest`.
    pub fn new(size: Size, rest: &str) -> Self {
        let meter: Meter = glib::Object::new();
        meter.imp().size.set(size);
        meter.add_css_class(size.class());
        if let Some(word) = meter.imp().word.borrow().as_ref() {
            word.set_xalign(if size == Size::Card { 0.0 } else { 1.0 });
        }
        meter.rest(rest);
        meter
    }

    /// No sound to show: the track empty and `word`, which says why.
    pub fn rest(&self, word: &str) {
        let imp = self.imp();
        let unchanged = imp.reading.get().is_none() && *imp.rest.borrow() == word;
        if unchanged && self.has_css_class("rest") {
            return;
        }
        imp.reading.set(None);
        imp.shown.set(None);
        if *imp.rest.borrow() != word {
            imp.rest.replace(word.to_owned());
            self.queue_resize();
        }
        self.set_classes(None);
        self.say(word, FLOOR_DB);
        self.queue_draw();
    }

    /// A reading of the sound, as a linear peak.
    pub fn take(&self, peak: f32) {
        self.take_at(peak, Instant::now());
    }

    fn take_at(&self, peak: f32, now: Instant) {
        let imp = self.imp();
        let reading = match imp.reading.get() {
            Some(mut reading) => {
                reading.take(peak, now);
                reading
            }
            None => Reading::first(peak, now),
        };
        imp.reading.set(Some(reading));
        let shown = reading.shown(now);
        let before = imp.shown.replace(Some(shown));
        if before == Some(shown) {
            return;
        }
        if before.map(|before| before.zone) != Some(shown.zone) {
            self.set_classes(Some(shown.zone));
            self.say(&shown.zone.word(), shown.held_db.round());
        }
        self.queue_draw();
    }

    /// Whether the peak held says "Alto demais".
    pub fn too_loud(&self) -> bool {
        self.imp()
            .shown
            .get()
            .is_some_and(|shown| shown.zone == Zone::TooLoud)
    }

    /// The zone's class, or `rest`, on the meter.
    fn set_classes(&self, zone: Option<Zone>) {
        for each in ZONES {
            crate::processing::set_class(self, each.class(), zone == Some(each));
        }
        crate::processing::set_class(self, "rest", zone.is_none());
    }

    fn say(&self, word: &str, db: f64) {
        if let Some(label) = self.imp().word.borrow().as_ref() {
            label.set_label(word);
        }
        self.update_property(&[
            gtk::accessible::Property::ValueNow(db),
            gtk::accessible::Property::ValueText(word),
            // GTK 4.24 gives AT-SPI no value text: the description says it.
            gtk::accessible::Property::Description(word),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The linear peak of `db` dBFS.
    fn linear(db: f64) -> f32 {
        10f64.powf(db / 20.0) as f32
    }

    /// The thresholds of the meter the owner approved (the mockup's
    /// `meterWord`): above −3 dB too loud, above −9 almost, under −42 low.
    #[test]
    fn zones_by_held_level() {
        let cases = [
            (-60.0, Zone::Low),
            (-42.5, Zone::Low),
            (-42.0, Zone::Good),
            (-23.6, Zone::Good),
            (-9.0, Zone::Good),
            (-8.9, Zone::AlmostTooLoud),
            (-3.0, Zone::AlmostTooLoud),
            (-2.9, Zone::TooLoud),
            (0.0, Zone::TooLoud),
        ];
        for (db, zone) in cases {
            assert_eq!(Zone::of(db), zone, "{db} dB");
        }
    }

    #[test]
    fn peak_holds_then_falls() {
        let start = Instant::now();
        let mut reading = Reading::first(linear(-10.0), start);
        reading.take(linear(-30.0), start + Duration::from_millis(500));
        let shown = reading.shown(start + Duration::from_millis(500));
        assert!((shown.held_db + 10.0).abs() < 0.01, "{shown:?}");
        assert!((shown.level_db + 30.0).abs() < 0.01, "{shown:?}");
        // Half a second past the hold, the tick fell 10 dB.
        let later = start + HOLD + Duration::from_millis(500);
        reading.take(linear(-30.0), later);
        assert!((reading.shown(later).held_db + 20.0).abs() < 0.01);
    }

    /// Once the tick reached the level, a steady reading shows the same:
    /// nothing to draw, so a silent device costs nothing.
    #[test]
    fn fallen_tick_rests() {
        let start = Instant::now();
        let mut reading = Reading::first(linear(-6.0), start);
        let mut now = start;
        let mut shown = reading.shown(now);
        for _ in 0..200 {
            now += Duration::from_millis(40);
            reading.take(0.0, now);
            shown = reading.shown(now);
        }
        assert_eq!(shown.held_db, FLOOR_DB);
        now += Duration::from_millis(40);
        reading.take(0.0, now);
        assert_eq!(reading.shown(now), shown);
    }

    #[test]
    fn clip_reddens_until_fallen() {
        let start = Instant::now();
        let mut reading = Reading::first(1.0, start);
        assert!(reading.shown(start).clipped);
        let soon = start + Duration::from_secs(1);
        reading.take(linear(-20.0), soon);
        assert!(reading.shown(soon).clipped, "red while the peak holds");
        let fallen = start + HOLD + Duration::from_secs(2);
        reading.take(linear(-20.0), fallen);
        let shown = reading.shown(fallen);
        assert!(!shown.clipped, "{shown:?}");
        assert!((shown.held_db + 20.0).abs() < 0.01);
    }
}
