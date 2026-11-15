//! The sound arriving at a strip, drawn inside its volume.
use super::node_named;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

/// How fast the drawn level catches up with the reading, per second: the
/// 150 ms ease of Plasma's volume applet, as an exponential chase.
const CATCH_UP: f64 = 8.0;

/// The sound arriving now, drawn over the volume as one lighter bar.
///
/// The shape of BigDesktop's applet: the volume's own rounded groove drawn
/// again one tint lighter, never past the handle (its width is the level
/// times the handle's position), chasing each reading over a few frames and
/// absent at silence. Readings arrive only while a page shows the strip, and
/// the tick callback that animates them removes itself once the bar reaches
/// the reading, so nothing runs while nothing plays.
pub(super) struct Band {
    pub(super) area: gtk::DrawingArea,
    shown: Cell<f64>,
    target: Cell<f64>,
    animating: Cell<bool>,
    /// The frame time of the last step, in microseconds; 0 before the first.
    last: Cell<i64>,
}

impl Band {
    pub(super) fn new(scale: &gtk::Scale) -> Rc<Self> {
        let band = Rc::new(Band {
            area: gtk::DrawingArea::builder()
                .css_classes(["level"])
                // The handle under it takes the drag.
                .can_target(false)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
            shown: Cell::new(0.0),
            target: Cell::new(0.0),
            animating: Cell::new(false),
            last: Cell::new(0),
        });
        {
            // Weak: the draw function holds the scale.
            let area = band.area.downgrade();
            scale.connect_value_changed(move |_| {
                if let Some(area) = area.upgrade() {
                    area.queue_draw();
                }
            });
        }
        let (scale, weak) = (scale.clone(), Rc::downgrade(&band));
        band.area.set_draw_func(move |area, cr, _, _| {
            if let Some(band) = weak.upgrade() {
                band.draw(&scale, area, cr);
            }
        });
        band
    }

    /// Draw the bar over the groove of `scale`, up to the level shown.
    fn draw(&self, scale: &gtk::Scale, area: &gtk::DrawingArea, cr: &gtk::cairo::Context) {
        let reached = self.shown.get();
        if reached <= 0.005 {
            return;
        }
        // The trough, not the scale: the scale's allocation includes the
        // room the handle overhangs.
        let Some(trough) = node_named(scale.first_child(), "trough") else {
            return;
        };
        let Some(groove) = trough.compute_bounds(area) else {
            return;
        };
        let left = f64::from(groove.x());
        let filled = node_named(trough.first_child(), "slider")
            .and_then(|handle| handle.compute_bounds(area))
            .map_or(left + f64::from(groove.width()), |handle| {
                f64::from(handle.x()) + f64::from(handle.width()) / 2.0
            });
        let thickness = f64::from(groove.height());
        let radius = thickness / 2.0;
        let width = (filled - left) * reached;
        if width <= thickness {
            return;
        }
        let top = f64::from(groove.y());
        cr.new_sub_path();
        cr.arc(
            left + radius,
            top + radius,
            radius,
            FRAC_PI_2,
            PI + FRAC_PI_2,
        );
        cr.arc(
            left + width - radius,
            top + radius,
            radius,
            PI + FRAC_PI_2,
            FRAC_PI_2,
        );
        cr.close_path();
        let colour = area.color();
        cr.set_source_rgba(
            f64::from(colour.red()),
            f64::from(colour.green()),
            f64::from(colour.blue()),
            f64::from(colour.alpha()),
        );
        let _ = cr.fill();
    }

    /// Chase `level` (0 to 1 of the handle's position) from what is drawn.
    pub(super) fn set(self: &Rc<Self>, level: f64) {
        self.target.set(level);
        if self.animating.get() || (self.shown.get() - level).abs() < 0.005 {
            return;
        }
        self.animating.set(true);
        self.last.set(0);
        let weak = Rc::downgrade(self);
        self.area.add_tick_callback(move |area, clock| {
            let Some(band) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let now = clock.frame_time();
            let elapsed = match band.last.replace(now) {
                0 => 1.0 / 60.0,
                last => (now - last) as f64 / 1e6,
            };
            let target = band.target.get();
            let shown = band.shown.get();
            let next = shown + (target - shown) * (1.0 - (-CATCH_UP * elapsed).exp());
            area.queue_draw();
            if (next - target).abs() < 0.005 {
                band.shown.set(target);
                band.animating.set(false);
                return glib::ControlFlow::Break;
            }
            band.shown.set(next);
            glib::ControlFlow::Continue
        });
    }
}
