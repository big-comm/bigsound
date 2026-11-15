//! Every slider of the window, and what the mouse wheel does over one.
//!
//! The wheel over a slider scrolls the page the slider sits in, unless the
//! slider has the keyboard focus: a person scrolling down a page of volumes
//! must not change the one that passes under the pointer. A click on a
//! slider gives it the focus, and from then on the wheel adjusts it.
//! Keyboard and accessibility value changes never go through the wheel.
use gtk::prelude::*;

/// A slider from `min` to `max` in steps of `step`, as
/// `gtk::Scale::with_range` makes it, that leaves the wheel to the page
/// while it does not have the focus.
///
/// GtkRange takes the wheel with an `EventControllerScroll` of its own,
/// which stops the event. Turning that controller off lets the event go on
/// to the scrolled window around the slider, which scrolls with its own
/// smooth and kinetic handling, touchpads included; with the focus the
/// controller is back and the slider takes the wheel.
pub fn page_scale(orientation: gtk::Orientation, min: f64, max: f64, step: f64) -> gtk::Scale {
    #[expect(
        clippy::disallowed_methods,
        reason = "the owner of every slider of the window"
    )]
    let scale = gtk::Scale::with_range(orientation, min, max, step);
    let wheel = scale
        .observe_controllers()
        .iter::<gtk::glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::EventControllerScroll>().ok())
        .expect("a GtkRange takes the wheel with a scroll controller of its own");
    wheel.set_propagation_phase(gtk::PropagationPhase::None);
    let wheel = wheel.downgrade();
    scale.connect_has_focus_notify(move |scale| {
        if let Some(wheel) = wheel.upgrade() {
            wheel.set_propagation_phase(if scale.has_focus() {
                gtk::PropagationPhase::Bubble
            } else {
                gtk::PropagationPhase::None
            });
        }
    });
    scale
}
