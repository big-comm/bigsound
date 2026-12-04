//! The mixer strip: the one row every volume of the app is drawn with.
//!
//! Line 1 names what it is, its state and its tools; then mute, the volume
//! with the sound arriving drawn inside it, and the typed percentage. Under
//! them, when they apply: what the level means in words, for a microphone,
//! the note above 100 %, one line per channel, and what the page adds (a
//! prompt, the device's further settings).
use crate::controls::{self, Unit};
use crate::tr;
use bigsound_audio::{Volume, channel_abbreviation};
use fader::Fader;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

mod fader;
mod level;

pub const MAX: f64 = Volume::MAX_PERCENT;

/// A percentage of PipeWire's cubic volume in decibels: 60·log10(v).
pub fn decibels(percent: f64) -> String {
    if percent <= 0.0 {
        return controls::with_unit("\u{2212}∞", Unit::Db);
    }
    controls::text(60.0 * (percent / 100.0).log10(), Unit::Db)
}

/// The level at and under which a microphone's words say there is no
/// sound, in dBFS; above it the strip words a voice as Speak does.
const SILENT_DBFS: f64 = -60.0;

/// How fast the level the words read falls back after a peak, in dB per
/// second, so a word holds between syllables.
const WORDS_DECAY_DB_PER_SECOND: f64 = 11.76;

/// What a microphone's level of `dbfs` means on its strip: no sound at
/// [`SILENT_DBFS`] and under, else the word of [`crate::meter::Zone`].
fn level_word(dbfs: f64) -> String {
    if dbfs <= SILENT_DBFS {
        return tr("No sound");
    }
    crate::meter::Zone::of(dbfs).word()
}

/// A linear peak in dBFS, one decimal: "−12,3", "0,0", "−∞" for silence.
fn peak_text(peak: f32) -> String {
    if peak <= 0.0 {
        return "\u{2212}∞".to_owned();
    }
    controls::number(f64::from(bigsound_audio::peak_dbfs(peak)), Unit::Db)
}

/// A percentage as the volume number shows it.
pub fn percent_text(percent: f64) -> String {
    controls::text(percent.round(), Unit::Percent)
}

/// What the volume number says while muted, in place of its percentage.
pub fn muted_text() -> String {
    gettextrs::pgettext("volume", "Muted")
}

/// The volume number of `adjustment`, typed from 0 to [`MAX`] with the
/// range in `hint`, as wide as it is when it says [`muted_text`]. It rests
/// while `scale`, the scale or the widget holding it, rests: a number typed
/// then would move the resting scale.
pub fn volume_number(
    hint: &gtk::Revealer,
    adjustment: &gtk::Adjustment,
    scale: &impl IsA<gtk::Widget>,
) -> gtk::EditableLabel {
    let value = controls::number_label();
    scale
        .bind_property("sensitive", &value, "sensitive")
        .sync_create()
        .build();
    value.set_valign(gtk::Align::Center);
    controls::typed_number((0.0, MAX), 1.0, Unit::Percent, &value, hint, adjustment);
    let chars = muted_text()
        .chars()
        .count()
        .max(percent_text(MAX).chars().count()) as i32;
    value.set_width_chars(chars);
    value.set_max_width_chars(chars);
    value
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
pub(crate) fn stereo(positions: &[u32]) -> bool {
    positions
        .iter()
        .map(|position| channel_abbreviation(*position))
        .eq([Some("FL"), Some("FR")])
}

/// The first child of `parent` drawn under the CSS node `name`: `trough`,
/// `slider`. GTK has no accessor for these.
fn node_named(parent: &impl IsA<gtk::Widget>, name: &str) -> Option<gtk::Widget> {
    big_gtk_kit::widget_tree::children(parent).find(|child| child.css_name() == name)
}

/// The scale's handle, which is active while the person holds it.
fn handle(scale: &gtk::Scale) -> Option<gtk::Widget> {
    node_named(scale, "trough").and_then(|trough| node_named(&trough, "slider"))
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

/// The line a page adds under the strip, such as "Looks like headphones?": hidden
/// until the page fills it.
fn page_line() -> gtk::Box {
    gtk::Box::builder()
        .spacing(6)
        .visible(false)
        .css_classes(["strip-below"])
        .build()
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
        .valign(gtk::Align::Center)
        .css_classes(["flat", "mute"])
        .tooltip_text(tr("Mute"))
        .build()
}

/// What shows in place of the volume while each channel has its own.
fn together_note() -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .visible(false)
        .css_classes(["dim-label"])
        .build()
}

/// How the channels' own volumes are named, by their count: each side of a
/// stereo device, each speaker of a surround output, each channel of
/// anything else.
pub(crate) struct PerChannel {
    pub(crate) title: String,
    /// The tool's word.
    word: String,
    /// The switch's or the tool's accessible name, with `{name}`.
    pub(crate) of: String,
    /// What shows in place of the volume.
    note: String,
}

/// The names of `count` channels' own volumes; `speakers` for an output.
pub(crate) fn per_channel(count: usize, speakers: bool) -> PerChannel {
    if count == 2 {
        PerChannel {
            title: tr("Volume of each side"),
            word: tr("Each side"),
            of: tr("Volume of each side of {name}"),
            note: tr("One volume for each side"),
        }
    } else if speakers {
        PerChannel {
            title: tr("Volume of each speaker"),
            word: tr("Each speaker"),
            of: tr("Volume of each speaker of {name}"),
            note: tr("One volume for each speaker"),
        }
    } else {
        PerChannel {
            title: tr("Volume of each channel"),
            word: tr("Each channel"),
            of: tr("Volume of each channel of {name}"),
            note: tr("One volume for each channel"),
        }
    }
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

/// "Above 100%, the sound may distort.", with the way to the clipping
/// protection.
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
    over.append(&gtk::Label::new(Some(&tr(
        "Above 100%, the sound may distort.",
    ))));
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
    pub tag: gtk::Label,
    pub tools: gtk::Box,
    /// Whether each channel has its own volume: a tool of the first line,
    /// or the switch of [`Strip::channels_section`] in the page's further
    /// settings.
    pub split: gtk::ToggleButton,
    split_word: gtk::Label,
    /// The section of the page's further settings that holds the channels,
    /// once the page asked for one, and its title.
    section: RefCell<Option<(gtk::ListBoxRow, gtk::Label, gtk::Switch)>>,
    words: RefCell<Vec<gtk::Label>>,
    /// Whether the window has the room for the tools' words and the
    /// channels' Testar.
    words_shown: Cell<bool>,
    mute: gtk::ToggleButton,
    main: Rc<Fader>,
    together: gtk::Label,
    /// What the level means, under the volume, once the page asks for it
    /// (see [`Strip::say_level`]).
    level_word: gtk::Label,
    /// The level the words read, falling back from each peak, and when it
    /// was read; `None` while the strip says no words.
    worded: Cell<Option<(f64, Instant)>>,
    /// What shows in place of the volume's number while something else
    /// moves the volume (see [`Strip::automatic`]).
    automatic: gtk::Label,
    over: gtk::Box,
    channels: gtk::Grid,
    lines: RefCell<Vec<Line>>,
    /// A line the page adds under the strip, such as "Looks like headphones?".
    pub below: gtk::Box,
    /// Lines the page adds under the strip's own, such as the answer to
    /// "Test the sound".
    pub after: gtk::Box,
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
    /// A strip; `testable`, for outputs, gives each channel a test tone and
    /// the mute button a speaker, where an input's has a microphone.
    pub fn new(testable: bool, write: impl Fn(Write) + 'static) -> Rc<Self> {
        let (split, word) = tool("object-flip-horizontal-symbolic", &tr("Each side"), false);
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
            tag: in_use_tag(),
            tools: gtk::Box::builder()
                .spacing(2)
                .halign(gtk::Align::End)
                .hexpand(true)
                .build(),
            split,
            split_word: word.clone(),
            section: RefCell::default(),
            words: RefCell::new(vec![word]),
            words_shown: Cell::new(true),
            mute: mute_button(),
            main: Fader::new(),
            together: together_note(),
            level_word: gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .visible(false)
                .css_classes(["caption"])
                .build(),
            worded: Cell::new(None),
            automatic: gtk::Label::builder()
                .visible(false)
                .valign(gtk::Align::Center)
                .css_classes(["strip-value"])
                .build(),
            over: over_line(),
            channels: channels_grid(),
            lines: RefCell::default(),
            below: page_line(),
            after: gtk::Box::new(gtk::Orientation::Vertical, 0),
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
        strip.mute_icon();
        strip
    }

    /// Lay the parts out: the lead beside the name line and the volume
    /// line, then the hint, the channels, the note above 100 %, the page's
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
        line.append(&self.automatic);
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .css_classes(["strip-grid"])
            .build();
        grid.attach(&self.lead, 0, 0, 1, 2);
        grid.attach(&self.head, 1, 0, 1, 1);
        grid.attach(&line, 1, 1, 1, 1);
        grid.attach(&self.main.hint, 1, 2, 1, 1);
        grid.attach(&self.level_word, 1, 3, 1, 1);
        grid.attach(&self.channels, 1, 4, 1, 1);
        grid.attach(&self.over, 1, 5, 1, 1);
        grid.attach(&self.below, 1, 6, 1, 1);
        grid.attach(&self.after, 1, 7, 1, 1);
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
                strip.main.set_muted(mute.is_active());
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
        self.channels
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Channels of {name}").replace("{name}", label),
            )]);
        self.main
            .name(&tr("Volume of {name}").replace("{name}", label));
        self.name_lines();
    }

    pub fn name(&self) -> String {
        self.name_text.borrow().clone()
    }

    /// Put the focus on the volume.
    pub fn focus_volume(&self) {
        self.main.scale.grab_focus();
    }

    pub fn name_label(&self) -> &gtk::Label {
        &self.name
    }

    /// Show a word-labeled tool's word only when the window has the room.
    pub fn add_word(&self, word: &gtk::Label) {
        self.words.borrow_mut().push(word.clone());
    }

    pub fn set_words(&self, shown: bool) {
        self.words_shown.set(shown);
        for word in self.words.borrow().iter() {
            word.set_visible(shown);
        }
        for line in self.lines.borrow().iter() {
            if let Some((_, words)) = &line.test {
                words.set_visible(shown);
            }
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
        // One channel has nothing to split.
        let several = volume.is_some_and(|volume| volume.channels.len() > 1);
        self.split.set_visible(several);
        // A node down to one channel shows the main volume again.
        if !several {
            self.split.set_active(false);
        }
        if let Some((row, _, _)) = &*self.section.borrow() {
            row.set_visible(several);
        }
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
        self.mute.set_icon_name(crate::volume_line::mute_icon_name(
            self.testable,
            self.mute.is_active(),
        ));
    }

    /// The note above 100 % while any volume shown is past 100 %. The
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

    /// While something else than the person moves the volume, `shown` in
    /// place of its number, and `about` in the number's tooltip and the
    /// scale's description: the scales then only show the volume.
    pub fn automatic(&self, said: Option<(&str, &str)>) {
        let (shown, about) = said.unwrap_or_default();
        self.automatic.set_text(shown);
        self.automatic
            .set_tooltip_text(said.is_some().then_some(about));
        if said.is_some() {
            self.main
                .scale
                .update_property(&[gtk::accessible::Property::Description(about)]);
        } else {
            self.main
                .scale
                .reset_property(gtk::AccessibleProperty::Description);
        }
        self.split_changed();
    }

    fn split_changed(&self) {
        let split = self.split.is_active();
        let automatic = !self.automatic.text().is_empty();
        self.main.overlay.set_visible(!split);
        self.main.value.set_visible(!split && !automatic);
        self.automatic.set_visible(!split && automatic);
        self.main.scale.set_sensitive(!automatic);
        self.together.set_visible(split);
        self.channels.set_visible(split);
        self.channels.set_sensitive(!automatic);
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
            volume.positions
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
                // A narrow window keeps the icon, so the volume has the room.
                words.set_visible(self.words_shown.get());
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
        let named = per_channel(self.lines.borrow().len(), self.testable);
        let whose = named.of.replace("{name}", &label);
        self.split_word.set_text(&named.word);
        self.split.set_tooltip_text(Some(&named.title));
        self.split
            .update_property(&[gtk::accessible::Property::Label(&whose)]);
        self.together.set_text(&named.note);
        if let Some((row, title, switch)) = &*self.section.borrow() {
            title.set_text(&named.title);
            row.update_property(&[gtk::accessible::Property::Label(&named.title)]);
            switch.update_property(&[gtk::accessible::Property::Label(&whose)]);
        }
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

    /// Move the channels out of the first line into a section of the
    /// page's further settings, the row returned, with a switch in place of
    /// the tool: a page with further settings keeps one button on the strip.
    pub fn channels_section(&self) -> gtk::ListBoxRow {
        self.tools.remove(&self.split);
        if let Some(grid) = self.channels.parent().and_downcast::<gtk::Grid>() {
            grid.remove(&self.channels);
        }
        let title = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        // The tool, out of sight, keeps the state the strip reads.
        switch
            .bind_property("active", &self.split, "active")
            .bidirectional()
            .sync_create()
            .build();
        let head = gtk::Box::builder().spacing(12).build();
        head.append(&title);
        head.append(&switch);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["channels-section"])
            .build();
        column.append(&head);
        column.append(&self.channels);
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .focusable(false)
            .visible(false)
            .child(&column)
            .build();
        self.section.replace(Some((row.clone(), title, switch)));
        self.name_lines();
        row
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
            if let Some(strip) = weak.upgrade()
                && strip.tests.get() == test
                && !strip.tone_seen.get()
            {
                strip.testing.set(None);
                strip.testing_shown();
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

    /// A reading of the sound arriving, as a linear peak, drawn in the
    /// volume and said in dBFS in its tooltip.
    pub fn level(&self, peak: f32) {
        let peak = if self.mute.is_active() { 0.0 } else { peak };
        let level = f64::from(peak.clamp(0.0, 1.0)).cbrt();
        self.main.band.set(level);
        for line in self.lines.borrow().iter() {
            line.fader.band.set(level);
        }
        let text = tr("Peak: {level} dBFS").replace("{level}", &peak_text(peak));
        if self.main.overlay.tooltip_text().as_deref() != Some(text.as_str()) {
            self.main.overlay.set_tooltip_text(Some(&text));
        }
        self.word_level(peak);
    }

    /// Say under the volume what the level means, while readings arrive
    /// and the strip is not muted.
    pub fn say_level(&self) {
        self.worded.set(Some((SILENT_DBFS, Instant::now())));
    }

    /// Word the reading `peak`, the level falling back from earlier peaks.
    fn word_level(&self, peak: f32) {
        let Some((held, at)) = self.worded.get() else {
            return;
        };
        let now = Instant::now();
        let fallen = held - WORDS_DECAY_DB_PER_SECOND * now.duration_since(at).as_secs_f64();
        let level = f64::from(bigsound_audio::peak_dbfs(peak))
            .max(fallen)
            .max(SILENT_DBFS);
        self.worded.set(Some((level, now)));
        let word = level_word(level);
        if self.level_word.label() != word {
            self.level_word.set_label(&word);
        }
        self.level_word.set_visible(!self.mute.is_active());
    }

    /// No reading: nothing drawn, and no peak to say.
    pub fn silence(&self) {
        self.level(0.0);
        self.main.overlay.set_tooltip_text(None);
        self.level_word.set_visible(false);
        if self.worded.get().is_some() {
            self.say_level();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip with no volume to show rests its typed number with its
    /// scale: a number typed then would write a volume.
    #[test]
    #[ignore = "needs a display: run the test binary under a hidden Wayland session with --ignored"]
    fn strip_without_volume_rests_number() {
        gtk::init().expect("a display");
        let strip = Strip::new(false, |_| {});
        assert!(strip.main.value.is_sensitive());
        strip.show(None);
        assert!(!strip.main.value.is_sensitive());
    }

    #[test]
    fn volume_reads_in_cubic_decibels() {
        assert_eq!(decibels(100.0), "0.0 dB");
        assert_eq!(decibels(153.0), "+11.1 dB");
        assert_eq!(decibels(50.0), "\u{2212}18.1 dB");
        assert_eq!(decibels(0.0), "\u{2212}∞ dB");
    }

    /// The strip's words at each edge, in dBFS. Oracle: the owner's choice
    /// of no sound at -60 and under, then Speak's zones: low under -42,
    /// good to -9, almost too loud to -3, too loud above.
    #[test]
    fn level_words_by_threshold() {
        let rows = [
            (-90.0, "No sound"),
            (-60.0, "No sound"),
            (-59.9, "Low"),
            (-42.1, "Low"),
            (-42.0, "Good level"),
            (-9.0, "Good level"),
            (-8.9, "Almost too loud"),
            (-3.0, "Almost too loud"),
            (-2.9, "Too loud"),
            (0.0, "Too loud"),
        ];
        for (dbfs, word) in rows {
            assert_eq!(level_word(dbfs), word, "{dbfs}");
        }
    }

    /// A peak in dBFS. Oracle: 20·log10 by hand, 0.5 being −6.02 dB.
    #[test]
    fn peak_reads_in_dbfs() {
        assert_eq!(peak_text(1.0), "0.0");
        assert_eq!(peak_text(0.5), "\u{2212}6.0");
        assert_eq!(peak_text(0.0), "\u{2212}∞");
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
