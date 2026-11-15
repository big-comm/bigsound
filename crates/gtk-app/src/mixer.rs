//! The mixer strip: the one row every volume of the app is drawn with.
//!
//! Line 1 names what it is, its state and its tools; under it, when the page
//! gives one, what it plays; then mute, the volume with the sound arriving
//! drawn inside it, and the typed percentage. Under them, when they apply:
//! the note above 100 %, one line per channel, and what the page adds (a
//! prompt, the device's further settings).
use crate::controls::{self, number_label, typed_number, Unit};
use crate::tr;
use bigsound_audio::{channel_abbreviation, Volume};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI};
use std::rc::{Rc, Weak};

pub const MAX: f64 = Volume::MAX_PERCENT;

/// How fast the drawn level catches up with the reading, per second: the
/// 150 ms ease of Plasma's volume applet, as an exponential chase.
const CATCH_UP: f64 = 8.0;

/// A percentage of PipeWire's cubic volume in decibels: 60·log10(v).
pub fn decibels(percent: f64) -> String {
    if percent <= 0.0 {
        return "\u{2212}∞ dB".to_owned();
    }
    controls::text(60.0 * (percent / 100.0).log10(), Unit::Db)
}

/// A percentage as the volume number shows it.
pub fn percent_text(percent: f64) -> String {
    controls::text(percent.round(), Unit::Percent)
}

/// What a person calls a channel, from its PipeWire position. Stereo says
/// left and right; a surround layout says which front, rear or side.
pub fn channel_name(position: u32, stereo: bool, index: usize) -> String {
    match channel_abbreviation(position) {
        Some("FL") if stereo => tr("Left"),
        Some("FR") if stereo => tr("Right"),
        Some("FL") => tr("Front left"),
        Some("FR") => tr("Front right"),
        Some("FC") => tr("Center"),
        Some("LFE") => tr("Subwoofer"),
        Some("RL") => tr("Rear left"),
        Some("RR") => tr("Rear right"),
        Some("RC") => tr("Rear center"),
        Some("SL") => tr("Side left"),
        Some("SR") => tr("Side right"),
        Some("MONO") => tr("Mono"),
        _ => tr("Channel {number}").replace("{number}", &(index + 1).to_string()),
    }
}

/// Whether `positions` is plain stereo, where the channels read as left and
/// right rather than front left and front right.
fn stereo(positions: &[u32]) -> bool {
    positions
        .iter()
        .map(|position| channel_abbreviation(*position))
        .eq([Some("FL"), Some("FR")])
}

/// The first of `from` and its siblings drawn under the CSS node `name`:
/// `trough`, `slider`. GTK has no accessor for these.
fn node_named(from: Option<gtk::Widget>, name: &str) -> Option<gtk::Widget> {
    let mut node = from;
    while let Some(child) = node {
        if child.css_name() == name {
            return Some(child);
        }
        node = child.next_sibling();
    }
    None
}

/// The scale's handle, which is active while the person holds it.
fn handle(scale: &gtk::Scale) -> Option<gtk::Widget> {
    node_named(scale.first_child(), "trough")
        .and_then(|trough| node_named(trough.first_child(), "slider"))
}

/// Whether the person is holding the scale's handle: a reading arriving then
/// would pull the handle from under the pointer.
pub fn held(scale: &gtk::Scale) -> bool {
    handle(scale).is_some_and(|slider| slider.state_flags().contains(gtk::StateFlags::ACTIVE))
}

/// Call `released` when the person lets go of the scale's handle. A press
/// anywhere on the scale drags the handle, but GTK marks the handle active
/// only for a press on the handle itself: the press marks it here too.
pub fn on_release(scale: &gtk::Scale, released: impl Fn() + 'static) {
    if let Some(handle) = handle(scale) {
        let press = gtk::EventControllerLegacy::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let slider = handle.downgrade();
        press.connect_event(move |_, event| {
            let primary = event
                .downcast_ref::<gdk::ButtonEvent>()
                .is_some_and(|button| button.button() == gdk::BUTTON_PRIMARY);
            if let Some(slider) = slider.upgrade().filter(|_| primary) {
                match event.event_type() {
                    gdk::EventType::ButtonPress => {
                        slider.set_state_flags(gtk::StateFlags::ACTIVE, false)
                    }
                    gdk::EventType::ButtonRelease => {
                        slider.unset_state_flags(gtk::StateFlags::ACTIVE)
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
        scale.add_controller(press);
        handle.connect_state_flags_changed(move |handle, before| {
            if before.contains(gtk::StateFlags::ACTIVE)
                && !handle.state_flags().contains(gtk::StateFlags::ACTIVE)
            {
                released();
            }
        });
    }
}

/// The sound arriving now, drawn over the volume as one lighter bar.
///
/// The shape of BigDesktop's applet: the volume's own rounded groove drawn
/// again one tint lighter, never past the handle (its width is the level
/// times the handle's position), chasing each reading over a few frames and
/// absent at silence. Readings arrive only while a page shows the strip, and
/// the tick callback that animates them removes itself once the bar reaches
/// the reading, so nothing runs while nothing plays.
struct Band {
    area: gtk::DrawingArea,
    shown: Cell<f64>,
    target: Cell<f64>,
    animating: Cell<bool>,
    /// The frame time of the last step, in microseconds; 0 before the first.
    last: Cell<i64>,
}

impl Band {
    fn new(scale: &gtk::Scale) -> Rc<Self> {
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
    fn set(self: &Rc<Self>, level: f64) {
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

/// One volume: the scale with its level, and the typed percentage.
struct Fader {
    scale: gtk::Scale,
    value: gtk::EditableLabel,
    hint: gtk::Revealer,
    band: Rc<Band>,
    overlay: gtk::Overlay,
    /// What the scale is called, for its accessible names.
    name: RefCell<String>,
}

impl Fader {
    fn new() -> Rc<Self> {
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, MAX, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_valign(gtk::Align::Center);
        scale.add_css_class("volume");
        scale.add_mark(100.0, gtk::PositionType::Top, None);
        let value = number_label();
        value.set_valign(gtk::Align::Center);
        value.add_css_class("strip-value");
        let hint = gtk::Revealer::new();
        hint.set_halign(gtk::Align::End);
        typed_number(
            (0.0, MAX),
            1.0,
            Unit::Percent,
            &value,
            &hint,
            &scale.adjustment(),
        );
        let band = Band::new(&scale);
        let overlay = gtk::Overlay::builder()
            .child(&scale)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        overlay.add_overlay(&band.area);
        let fader = Rc::new(Fader {
            scale,
            value,
            hint,
            band,
            overlay,
            name: RefCell::default(),
        });
        let weak = Rc::downgrade(&fader);
        fader.scale.connect_value_changed(move |_| {
            if let Some(fader) = weak.upgrade() {
                fader.describe();
            }
        });
        fader
    }

    /// The number, its tooltip with the dB and the accessible names, for the
    /// scale's value.
    fn describe(&self) {
        let percent = self.scale.value();
        let shown = percent_text(percent);
        if !self.value.is_editing() {
            self.value.set_text(&shown);
        }
        crate::processing::set_class(&self.value, "warning", percent > 100.0);
        self.value.set_tooltip_text(Some(
            &tr("Click to type · {decibels}").replace("{decibels}", &decibels(percent)),
        ));
        let name = self.name.borrow();
        self.value
            .update_property(&[gtk::accessible::Property::Label(
                &tr("{title}, in {unit}: {value}")
                    .replace("{title}", &name)
                    .replace("{unit}", &tr("percent"))
                    .replace("{value}", &shown),
            )]);
        self.scale
            .update_property(&[gtk::accessible::Property::ValueText(&shown)]);
    }

    fn name(&self, name: &str) {
        if *self.name.borrow() == name {
            return;
        }
        name.clone_into(&mut self.name.borrow_mut());
        self.scale
            .update_property(&[gtk::accessible::Property::Label(name)]);
        self.describe();
    }

    /// Show `percent` unless the person is moving the scale.
    fn show(&self, percent: f64) {
        if !held(&self.scale) && (self.scale.value() - percent).abs() >= 0.5 {
            self.scale.set_value(percent.round());
        }
    }
}

/// What a strip asks of its page: the writes, in the strip's own terms.
pub enum Write {
    Volume(f64),
    Muted(bool),
    /// Linear levels, one per channel.
    Channels(Vec<f32>),
    /// A test tone on the channel at this position.
    Test(u32),
}

/// One channel's line under the strip.
struct Line {
    position: u32,
    name: gtk::Label,
    fader: Rc<Fader>,
    test: Option<(gtk::Button, gtk::Stack)>,
}

/// A tool of the strip's first line: an icon and a short word, the word
/// hidden in a narrow window.
pub fn tool(icon: &str, word: &str, word_first: bool) -> (gtk::ToggleButton, gtk::Label) {
    let label = gtk::Label::new(Some(word));
    let image = gtk::Image::from_icon_name(icon);
    let content = gtk::Box::builder().spacing(4).build();
    if word_first {
        content.append(&label);
        content.append(&image);
    } else {
        content.append(&image);
        content.append(&label);
    }
    let button = gtk::ToggleButton::builder()
        .child(&content)
        .valign(gtk::Align::Center)
        .css_classes(["flat", "tool"])
        .build();
    (button, label)
}

/// "In use", beside the name of the device in use.
fn in_use_tag() -> gtk::Label {
    gtk::Label::builder()
        .label(tr("In use"))
        .visible(false)
        .valign(gtk::Align::Center)
        .css_classes(["strip-tag"])
        .build()
}

fn mute_button() -> gtk::ToggleButton {
    gtk::ToggleButton::builder()
        .icon_name("audio-volume-medium-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "mute"])
        .tooltip_text(tr("Mute"))
        .build()
}

/// What shows in place of the volume while each channel has its own.
fn together_note() -> gtk::Label {
    gtk::Label::builder()
        .label(tr("One volume for each channel"))
        .xalign(0.0)
        .hexpand(true)
        .visible(false)
        .css_classes(["dim-label"])
        .build()
}

/// One line per channel, shown while each channel has its own volume.
fn channels_grid() -> gtk::Grid {
    gtk::Grid::builder()
        .column_spacing(8)
        .visible(false)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["channels"])
        .build()
}

/// "Above 100% may distort.", with the way to the clipping protection.
fn over_line() -> gtk::Box {
    let over = gtk::Box::builder()
        .spacing(6)
        .visible(false)
        .css_classes(["over-note"])
        .build();
    over.append(
        &gtk::Image::builder()
            .icon_name("dialog-warning-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    over.append(&gtk::Label::new(Some(&tr("Above 100% may distort."))));
    over.append(
        &gtk::Button::builder()
            .label(tr("Clipping protection"))
            .action_name("app.protection-view")
            .css_classes(["link"])
            .build(),
    );
    over
}

/// The strip. Built by a page, which fills `lead`, adds tools, and gives it
/// a volume to show; what the person changes comes back through `write`.
pub struct Strip {
    pub row: gtk::ListBoxRow,
    pub lead: gtk::Box,
    name: gtk::Label,
    /// The name without the detail, as `name` holds both.
    name_text: RefCell<String>,
    head: gtk::Box,
    /// What it plays, on a line of its own under the name.
    media: gtk::Label,
    pub tag: gtk::Label,
    pub tools: gtk::Box,
    pub split: gtk::ToggleButton,
    words: RefCell<Vec<gtk::Label>>,
    mute: gtk::ToggleButton,
    main: Rc<Fader>,
    together: gtk::Label,
    over: gtk::Box,
    channels: gtk::Grid,
    lines: RefCell<Vec<Line>>,
    /// A line the page adds under the strip, such as "Parece um fone?".
    pub below: gtk::Box,
    /// The device's further settings, which the page fills.
    pub details: gtk::Revealer,
    /// Whose volume this is, in accessible names.
    label: RefCell<String>,
    volume: RefCell<Option<Volume>>,
    testable: bool,
    /// The channel under test, and whether its tone has shown in the graph.
    testing: Cell<Option<u32>>,
    tone_seen: Cell<bool>,
    tests: Cell<u64>,
    updating: Cell<bool>,
    write: Box<dyn Fn(Write)>,
    /// The strip as its own closures hold it.
    this: Weak<Strip>,
}

impl Strip {
    /// A strip; `testable` gives each channel a test tone, for outputs.
    pub fn new(testable: bool, write: impl Fn(Write) + 'static) -> Rc<Self> {
        let (split, word) = tool("object-flip-horizontal-symbolic", &tr("Channels"), false);
        split.set_tooltip_text(Some(&tr("Adjust channels separately")));
        let strip = Rc::new_cyclic(|this| Strip {
            row: gtk::ListBoxRow::new(),
            lead: gtk::Box::builder()
                .spacing(8)
                // Full height and first in its row, so Tab reaches the radio
                // before the tools: GTK orders focus by position.
                .valign(gtk::Align::Fill)
                .css_classes(["strip-lead"])
                .build(),
            name: gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
            name_text: RefCell::default(),
            head: gtk::Box::builder().spacing(6).build(),
            media: gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .visible(false)
                .css_classes(["dim-label", "strip-media"])
                .build(),
            tag: in_use_tag(),
            tools: gtk::Box::builder()
                .spacing(2)
                .halign(gtk::Align::End)
                .hexpand(true)
                .build(),
            split,
            words: RefCell::new(vec![word]),
            mute: mute_button(),
            main: Fader::new(),
            together: together_note(),
            over: over_line(),
            channels: channels_grid(),
            lines: RefCell::default(),
            below: gtk::Box::builder()
                .spacing(6)
                .visible(false)
                .css_classes(["strip-below"])
                .build(),
            details: gtk::Revealer::builder()
                .transition_type(gtk::RevealerTransitionType::SlideDown)
                .build(),
            label: RefCell::default(),
            volume: RefCell::default(),
            testable,
            testing: Cell::new(None),
            tone_seen: Cell::new(false),
            tests: Cell::new(0),
            updating: Cell::new(false),
            write: Box::new(write),
            this: this.clone(),
        });
        strip.assemble();
        strip.connect();
        strip
    }

    /// Lay the parts out: the lead beside the name line, the media line and
    /// the volume line, then the hint, the channels, the note above 100 %, the page's
    /// line, and the details under them all.
    fn assemble(&self) {
        self.tools.append(&self.split);
        self.head.append(&self.name);
        self.head.append(&self.tag);
        self.head.append(&self.tools);
        let line = gtk::Box::builder().spacing(6).build();
        line.append(&self.mute);
        line.append(&self.main.overlay);
        line.append(&self.together);
        line.append(&self.main.value);
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .css_classes(["strip-grid"])
            .build();
        grid.attach(&self.lead, 0, 0, 1, 3);
        grid.attach(&self.head, 1, 0, 1, 1);
        grid.attach(&self.media, 1, 1, 1, 1);
        grid.attach(&line, 1, 2, 1, 1);
        grid.attach(&self.main.hint, 1, 3, 1, 1);
        grid.attach(&self.channels, 1, 4, 1, 1);
        grid.attach(&self.over, 1, 5, 1, 1);
        grid.attach(&self.below, 1, 6, 1, 1);
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["strip"])
            .build();
        body.append(&grid);
        body.append(&self.details);
        self.row.set_activatable(false);
        self.row.set_focusable(false);
        self.row.set_child(Some(&body));
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.main.scale.connect_value_changed(move |scale| {
            if let Some(strip) = weak.upgrade() {
                strip.over_note();
                if !strip.updating.get() {
                    (strip.write)(Write::Volume(scale.value()));
                }
            }
        });
        let weak = Rc::downgrade(self);
        on_release(&self.main.scale, move || {
            if let Some(strip) = weak.upgrade() {
                strip.over_note();
            }
        });
        let weak = Rc::downgrade(self);
        self.mute.connect_toggled(move |mute| {
            if let Some(strip) = weak.upgrade() {
                strip.mute_icon();
                if !strip.updating.get() {
                    (strip.write)(Write::Muted(mute.is_active()));
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.split.connect_toggled(move |_| {
            if let Some(strip) = weak.upgrade() {
                strip.split_changed();
            }
        });
    }

    /// Name the strip: `name`, its dimmed `detail` after it, and `label`
    /// for the accessible names of its controls. One label, so the detail
    /// shrinks before the name does.
    pub fn titles(&self, name: &str, detail: &str, label: &str) {
        name.clone_into(&mut self.name_text.borrow_mut());
        let (markup, tooltip) = if detail.is_empty() {
            (glib::markup_escape_text(name).to_string(), name.to_owned())
        } else {
            (
                format!(
                    "{} <span size=\"small\" alpha=\"55%\">· {}</span>",
                    glib::markup_escape_text(name),
                    glib::markup_escape_text(detail)
                ),
                format!("{name} · {detail}"),
            )
        };
        // A label given its own text again lays the line out again.
        if self.name.label() != markup {
            self.name.set_markup(&markup);
            self.head.set_tooltip_text(Some(&tooltip));
        }
        if *self.label.borrow() == label {
            return;
        }
        label.clone_into(&mut self.label.borrow_mut());
        self.row
            .update_property(&[gtk::accessible::Property::Label(label)]);
        self.mute
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Mute {name}").replace("{name}", label),
            )]);
        self.split
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Adjust channels separately: {name}").replace("{name}", label),
            )]);
        self.channels
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Channels of {name}").replace("{name}", label),
            )]);
        self.main
            .name(&tr("Volume of {name}").replace("{name}", label));
        self.name_lines();
    }

    /// What the strip plays, `text`, on its own line under the name, cut at
    /// the end with the whole of it in its tooltip and in the row's
    /// accessible description; no line for the empty text.
    pub fn media(&self, text: &str) {
        if self.media.text() == text {
            return;
        }
        self.media.set_text(text);
        self.media.set_visible(!text.is_empty());
        if text.is_empty() {
            self.media.set_tooltip_text(None);
            self.row
                .reset_property(gtk::AccessibleProperty::Description);
        } else {
            self.media.set_tooltip_text(Some(text));
            self.row
                .update_property(&[gtk::accessible::Property::Description(text)]);
        }
    }

    pub fn name(&self) -> String {
        self.name_text.borrow().clone()
    }

    pub fn name_label(&self) -> &gtk::Label {
        &self.name
    }

    /// Show a word-labelled tool's word only when the window has the room.
    pub fn add_word(&self, word: &gtk::Label) {
        self.words.borrow_mut().push(word.clone());
    }

    pub fn set_words(&self, shown: bool) {
        for word in self.words.borrow().iter() {
            word.set_visible(shown);
        }
    }

    /// What the volume is for, said on hovering the strip and to a screen
    /// reader on its scale.
    pub fn about(&self, text: &str) {
        self.row.set_tooltip_text(Some(text));
        self.main
            .scale
            .update_property(&[gtk::accessible::Property::Description(text)]);
    }

    /// Show `volume`; `None` for a node that keeps no level.
    pub fn show(&self, volume: Option<&Volume>) {
        self.updating.set(true);
        self.main.overlay.set_sensitive(volume.is_some());
        self.mute.set_sensitive(volume.is_some());
        self.split
            .set_sensitive(volume.is_some_and(|volume| volume.channels.len() > 1));
        if let Some(volume) = volume {
            self.main.show(volume.percent());
            self.mute.set_active(volume.muted);
            if self.volume.borrow().as_ref().map(|old| &old.positions) != Some(&volume.positions)
                || self.lines.borrow().len() != volume.channels.len()
            {
                self.volume.replace(Some(volume.clone()));
                self.build_lines();
            } else {
                self.volume.replace(Some(volume.clone()));
            }
            for (line, level) in self.lines.borrow().iter().zip(&volume.channels) {
                line.fader.show(Volume::percent_of_level(*level));
            }
        } else {
            self.volume.replace(None);
        }
        self.updating.set(false);
        self.over_note();
    }

    fn mute_icon(&self) {
        self.mute.set_icon_name(if self.mute.is_active() {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-medium-symbolic"
        });
    }

    /// "Above 100% may distort" while any volume shown is past 100 %. The
    /// note sits under the scales, so showing it moves nothing above it; it
    /// goes once the handle is let go, as hiding it at the end of a scrolled
    /// page would move the page under the pointer.
    fn over_note(&self) {
        let lines = self.lines.borrow();
        let over = if self.split.is_active() {
            lines.iter().any(|line| line.fader.scale.value() > 100.5)
        } else {
            self.main.scale.value() > 100.5
        };
        let holding = held(&self.main.scale) || lines.iter().any(|line| held(&line.fader.scale));
        if over || !holding {
            self.over.set_visible(over);
        }
    }

    fn split_changed(&self) {
        let split = self.split.is_active();
        self.main.overlay.set_visible(!split);
        self.main.value.set_visible(!split);
        self.together.set_visible(split);
        self.channels.set_visible(split);
        self.over_note();
    }

    /// One line per channel of the volume shown.
    fn build_lines(&self) {
        while let Some(child) = self.channels.first_child() {
            self.channels.remove(&child);
        }
        let mut lines = self.lines.borrow_mut();
        lines.clear();
        let Some(volume) = self.volume.borrow().clone() else {
            return;
        };
        let positions = if volume.positions.len() == volume.channels.len() {
            volume.positions.clone()
        } else {
            vec![0; volume.channels.len()]
        };
        let stereo = stereo(&positions);
        for (index, position) in positions.iter().enumerate() {
            let name = gtk::Label::builder()
                .label(channel_name(*position, stereo, index))
                .xalign(0.0)
                .css_classes(["channel-name"])
                .build();
            let fader = Fader::new();
            let row = (index * 2) as i32;
            self.channels.attach(&name, 0, row, 1, 1);
            self.channels.attach(&fader.overlay, 1, row, 1, 1);
            self.channels.attach(&fader.value, 2, row, 1, 1);
            self.channels.attach(&fader.hint, 1, row + 1, 2, 1);
            let test = self.testable.then(|| {
                let words = gtk::Stack::new();
                words.add_named(&gtk::Label::new(Some(&tr("Test"))), Some("idle"));
                words.add_named(&gtk::Label::new(Some(&tr("Playing…"))), Some("playing"));
                let content = gtk::Box::builder().spacing(4).build();
                content.append(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
                content.append(&words);
                let button = gtk::Button::builder()
                    .child(&content)
                    .valign(gtk::Align::Center)
                    .tooltip_text(tr("Play a test sound on this channel only"))
                    .css_classes(["flat", "tool", "test"])
                    .build();
                self.channels.attach(&button, 3, row, 1, 1);
                (button, words)
            });
            lines.push(Line {
                position: *position,
                name,
                fader,
                test,
            });
        }
        drop(lines);
        self.name_lines();
        self.connect_lines();
    }

    fn name_lines(&self) {
        let label = self.label.borrow();
        for line in self.lines.borrow().iter() {
            let channel = line.name.text();
            line.fader.name(
                &tr("{channel}: {name}")
                    .replace("{channel}", &channel)
                    .replace("{name}", &label),
            );
            if let Some((button, _)) = &line.test {
                button.update_property(&[gtk::accessible::Property::Label(
                    &tr("Test {channel} on {name}")
                        .replace("{channel}", &channel)
                        .replace("{name}", &label),
                )]);
            }
        }
    }

    fn connect_lines(&self) {
        let strip = self.weak();
        for (index, line) in self.lines.borrow().iter().enumerate() {
            let weak = strip.clone();
            line.fader.scale.connect_value_changed(move |scale| {
                let Some(strip) = weak.upgrade() else {
                    return;
                };
                strip.over_note();
                if strip.updating.get() {
                    return;
                }
                let Some(mut channels) = strip
                    .volume
                    .borrow()
                    .as_ref()
                    .map(|volume| volume.channels.clone())
                else {
                    return;
                };
                if let Some(level) = channels.get_mut(index) {
                    *level = Volume::level_of_percent(scale.value());
                }
                (strip.write)(Write::Channels(channels));
            });
            let weak = strip.clone();
            on_release(&line.fader.scale, move || {
                if let Some(strip) = weak.upgrade() {
                    strip.over_note();
                }
            });
            if let Some((button, _)) = &line.test {
                let (weak, position) = (strip.clone(), line.position);
                button.connect_clicked(move |button| {
                    if let Some(strip) = weak.upgrade() {
                        strip.test(button, position);
                    }
                });
            }
        }
    }

    fn weak(&self) -> Weak<Strip> {
        self.this.clone()
    }

    fn test(&self, button: &gtk::Button, position: u32) {
        let test = self.tests.get() + 1;
        self.tests.set(test);
        self.testing.set(Some(position));
        self.tone_seen.set(false);
        self.testing_shown();
        (self.write)(Write::Test(position));
        if let Some(line) = self
            .lines
            .borrow()
            .iter()
            .find(|line| line.position == position)
        {
            crate::announce(
                button,
                &tr("Playing on {channel}").replace("{channel}", &line.name.text()),
            );
        }
        // A tone that never starts never shows in the graph; the button
        // comes back after the second the tone would have lasted.
        let weak = self.weak();
        glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
            if let Some(strip) = weak.upgrade() {
                if strip.tests.get() == test && !strip.tone_seen.get() {
                    strip.testing.set(None);
                    strip.testing_shown();
                }
            }
        });
    }

    /// Whether a test tone plays on this output now, from the graph.
    pub fn tone(&self, playing: bool) {
        if self.testing.get().is_none() {
            return;
        }
        if playing {
            self.tone_seen.set(true);
        } else if self.tone_seen.get() {
            self.testing.set(None);
            self.testing_shown();
        }
    }

    fn testing_shown(&self) {
        let testing = self.testing.get();
        for line in self.lines.borrow().iter() {
            if let Some((button, words)) = &line.test {
                let playing = testing == Some(line.position);
                words.set_visible_child_name(if playing { "playing" } else { "idle" });
                crate::processing::set_class(button, "playing", playing);
            }
        }
    }

    /// A reading of the sound arriving, as a linear peak.
    pub fn level(&self, peak: f32) {
        let level = if self.mute.is_active() {
            0.0
        } else {
            f64::from(peak.clamp(0.0, 1.0)).cbrt()
        };
        self.main.band.set(level);
        for line in self.lines.borrow().iter() {
            line.fader.band.set(level);
        }
    }

    pub fn silence(&self) {
        self.level(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_reads_in_cubic_decibels() {
        assert_eq!(decibels(100.0), "0.0 dB");
        assert_eq!(decibels(153.0), "+11.1 dB");
        assert_eq!(decibels(50.0), "\u{2212}18.1 dB");
        assert_eq!(decibels(0.0), "\u{2212}∞ dB");
    }

    #[test]
    fn channels_named_by_layout() {
        // SPA's positions: FL 3, FR 4, FC 5, LFE 6, RL 12, RR 13.
        assert!(stereo(&[3, 4]));
        assert_eq!(channel_name(3, true, 0), "Left");
        let surround = [3, 4, 5, 6, 12, 13];
        assert!(!stereo(&surround));
        let names: Vec<String> = surround
            .iter()
            .enumerate()
            .map(|(index, position)| channel_name(*position, false, index))
            .collect();
        assert_eq!(
            names,
            [
                "Front left",
                "Front right",
                "Center",
                "Subwoofer",
                "Rear left",
                "Rear right"
            ]
        );
    }
}
