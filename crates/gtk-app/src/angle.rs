//! Abertura and Altura, the angle of the virtual speakers: sliders that
//! stop only at the angles of the grid BigSound plays. An angle chooses
//! the impulse responses the device's graph loads, so a change reloads the
//! graph and the sound pauses for about a second. The slider applies its
//! angle once let go, or once keys or a screen reader stop moving it, and
//! shows it loading while BigSound takes the new angle. An angle typed in
//! its number goes to the nearest stop.
use crate::client::{Client, Command};
use crate::controls::{Unit, number, number_label, slider_row, typed_number};
use crate::{mixer, tr};
use big_bass::control::hrtf;
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How long the slider rests after a key or a screen reader moved it
/// before its angle applies: a held arrow key moves it every few tens of
/// milliseconds, and each step would reload the graph.
const SETTLE: Duration = Duration::from_millis(500);

/// `angle` as it reads: "47°", "−15°".
fn degrees(angle: f64) -> String {
    format!("{}°", number(angle, Unit::Plain))
}

/// A slider whose value is the index of a stop of `grid`, a mark at each
/// stop and the angle under those of `labeled`.
fn stops(grid: &[f64], labeled: &[f64]) -> gtk::Scale {
    let last = grid.len().saturating_sub(1) as f64;
    let scale = crate::scale::page_scale(gtk::Orientation::Horizontal, 0.0, last, 1.0);
    // A drag moves from stop to stop.
    scale.set_round_digits(0);
    scale.set_draw_value(false);
    scale.add_css_class("stops");
    // A place, not an amount: no fill up to the handle.
    scale.set_has_origin(false);
    for (index, angle) in grid.iter().enumerate() {
        let label = labeled.contains(angle).then(|| degrees(*angle));
        scale.add_mark(index as f64, gtk::PositionType::Bottom, label.as_deref());
    }
    scale
}

pub struct Angle {
    pub row: adw::PreferencesRow,
    param: &'static str,
    /// The angles the slider stops at, ascending; its value is an index.
    grid: &'static [f64],
    scale: gtk::Scale,
    /// The angle in degrees, which the number types; the slider follows it
    /// to the nearest stop.
    degrees: gtk::Adjustment,
    value: gtk::EditableLabel,
    title: String,
    spinner: adw::Spinner,
    /// The angle the files hold.
    applied: Cell<f64>,
    /// A write of this angle is on its way to the files.
    writing: Cell<bool>,
    /// The wait after a key or a screen reader moved the slider.
    settle: RefCell<Option<glib::SourceId>>,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

impl Angle {
    /// A slider for parameter `param` over `grid`, the marks at `labeled`
    /// carrying their angle.
    pub fn new(
        (param, grid, labeled): (&'static str, &'static [f64], &[f64]),
        title: &str,
        subtitle: &str,
        client: &Weak<Client>,
        updating: &Rc<Cell<bool>>,
    ) -> Rc<Self> {
        let scale = stops(grid, labeled);
        scale.update_property(&[
            gtk::accessible::Property::Label(title),
            gtk::accessible::Property::Description(subtitle),
        ]);
        let (first, last) = (
            grid.first().copied().unwrap_or_default(),
            grid.last().copied().unwrap_or_default(),
        );
        let degrees = gtk::Adjustment::new(first, first, last, 1.0, 10.0, 0.0);
        let value = number_label();
        value.set_valign(gtk::Align::Center);
        let hint = gtk::Revealer::builder().halign(gtk::Align::End).build();
        typed_number((first, last), 1.0, Unit::Plain, &value, &hint, &degrees);
        // Room for the degree sign.
        value.set_width_chars(value.width_chars() + 1);
        value.set_max_width_chars(value.width_chars());
        let loading = tr("Loading the sound at the new angle");
        let spinner = adw::Spinner::builder()
            .visible(false)
            .tooltip_text(&loading)
            .build();
        spinner
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&loading)]);
        let end = gtk::Box::builder().spacing(6).build();
        end.append(&spinner);
        end.append(&value);
        let row = slider_row(title, subtitle, &end, &scale, Some(&hint));
        let angle = Rc::new(Angle {
            row,
            param,
            grid,
            scale,
            degrees,
            value,
            title: title.to_owned(),
            spinner,
            applied: Cell::new(f64::NAN),
            writing: Cell::new(false),
            settle: RefCell::new(None),
            client: client.clone(),
            updating: updating.clone(),
        });
        angle.describe();
        angle.connect();
        angle
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.scale.connect_value_changed(move |scale| {
            let Some(angle) = weak.upgrade() else {
                return;
            };
            angle.describe();
            // A drag applies once let go.
            if !angle.updating.get() && !mixer::held(scale) {
                angle.wait_to_apply();
            }
        });
        let weak = Rc::downgrade(self);
        self.degrees.connect_value_changed(move |degrees| {
            if let Some(angle) = weak.upgrade() {
                angle.move_to(degrees.value());
            }
        });
        // Runs after the typed number has set the angle and written its text.
        let weak = Rc::downgrade(self);
        self.value.connect_editing_notify(move |value| {
            if let Some(angle) = weak.upgrade().filter(|_| !value.is_editing()) {
                angle.describe();
            }
        });
        let weak = Rc::downgrade(self);
        mixer::on_release(&self.scale, move || {
            if let Some(angle) = weak.upgrade() {
                angle.stop_waiting();
                angle.apply();
            }
        });
    }

    /// The angle the slider is at.
    fn angle(&self) -> f64 {
        let index = self.scale.value().round().max(0.0) as usize;
        self.grid
            .get(index)
            .or(self.grid.last())
            .copied()
            .unwrap_or_default()
    }

    /// Put the slider at the stop nearest `angle`, without writing it.
    fn show_angle(&self, angle: f64) {
        let nearest = hrtf::snap(self.grid, angle);
        if let Some(index) = self.grid.iter().position(|stop| *stop == nearest) {
            let updating = self.updating.replace(true);
            self.scale.set_value(index as f64);
            self.updating.set(updating);
        }
    }

    /// Move the slider to the stop nearest `angle`, which then applies as
    /// a key's move does.
    fn move_to(&self, angle: f64) {
        let nearest = hrtf::snap(self.grid, angle);
        if let Some(index) = self.grid.iter().position(|stop| *stop == nearest) {
            self.scale.set_value(index as f64);
        }
    }

    fn describe(&self) {
        let angle = self.angle();
        self.degrees.set_value(angle);
        let shown = degrees(angle);
        self.scale
            .update_property(&[gtk::accessible::Property::ValueText(&shown)]);
        self.value
            .update_property(&[gtk::accessible::Property::Label(
                &tr("{title}, in {unit}: {value}")
                    .replace("{title}", &self.title)
                    .replace("{unit}", &tr("degrees"))
                    .replace("{value}", &shown),
            )]);
        if !self.value.is_editing() {
            self.value.set_text(&shown);
        }
    }

    /// Apply the angle once the slider rests for [`SETTLE`].
    fn wait_to_apply(self: &Rc<Self>) {
        self.stop_waiting();
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(angle) = weak.upgrade() {
                // The source ran, and is gone.
                angle.settle.take();
                angle.apply();
            }
        });
        self.settle.replace(Some(source));
    }

    fn stop_waiting(&self) {
        if let Some(source) = self.settle.take() {
            big_gtk_kit::source::remove(source);
        }
    }

    /// Play the angle the slider is at, one write at a
    /// time; a move made while one runs follows it.
    fn apply(self: &Rc<Self>) {
        let wanted = self.angle();
        if self.writing.get() || wanted == self.applied.get() {
            return;
        }
        let Some(client) = self.client.upgrade() else {
            return;
        };
        self.writing.set(true);
        self.show_busy();
        let angle = Rc::clone(self);
        glib::spawn_future_local(async move {
            let written = client.call(vec![Command::Set(angle.param, wanted)]).await;
            angle.writing.set(false);
            match written {
                Ok(()) => angle.applied.set(wanted),
                Err(error) => {
                    angle.show_angle(angle.applied.get());
                    crate::show_error(
                        &angle.scale,
                        &tr("Could not move the virtual speakers"),
                        &crate::cause(&error),
                    );
                }
            }
            angle.show_busy();
            angle.apply();
        });
    }

    fn show_busy(&self) {
        let busy = self.writing.get();
        self.spinner.set_visible(busy);
        self.scale
            .update_state(&[gtk::accessible::State::Busy(busy)]);
    }

    /// Show `state`; `available` while a voicing of the HRTF plays.
    pub fn sync(&self, state: &State, available: bool) {
        if let Some(&value) = state.parameters.get(self.param) {
            self.applied.set(value);
            // The angle the person is choosing stays where they put it.
            let choosing =
                self.writing.get() || self.settle.borrow().is_some() || mixer::held(&self.scale);
            if !choosing {
                self.show_angle(value);
            }
        }
        self.row.set_sensitive(available);
        // GTK reports a widget disabled to a screen reader only when the
        // widget itself is insensitive, not its row.
        self.scale.set_sensitive(available);
        self.show_busy();
    }
}
