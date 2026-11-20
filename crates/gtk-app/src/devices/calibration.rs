//! Ajustar volume: the dialog in which the microphone app's calibration
//! pass sets one microphone's volume while the person speaks, as the
//! microphone app's own window offers it. It runs `calibrate quick` of the
//! app's command line for that microphone; Cancel, or closing the dialog,
//! sends it SIGTERM, on which the pass puts back the volume it found. A
//! window that goes while it runs leaves the pass to end by itself, which
//! saves what it heard or puts the volume back.
use crate::client::{refresh, Client};
use crate::tr;
use big_gtk_kit::dialog::{Dialog, WeakDialog};
use bigsound_core::tool;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// How long the pass listens before it may give up on hearing anybody: the
/// `CALIBRATION_SECONDS` of the microphone app's command line.
const PASS_SECONDS: u32 = 8;

/// The pages, by name.
const PREPARE: &str = "prepare";
const LISTENING: &str = "listening";
const ADJUSTED: &str = "adjusted";
const FAILED: &str = "failed";

/// What the dialog shows and the pass it runs.
struct Calibration {
    dialog: WeakDialog,
    pages: gtk::Stack,
    start: gtk::Button,
    hearing: gtk::Label,
    progress: gtk::ProgressBar,
    time: gtk::Label,
    cancel: gtk::Button,
    done: gtk::Button,
    cause: gtk::Label,
    try_again: gtk::Button,
    /// The microphone's `node.name`.
    microphone: String,
    client: Weak<Client>,
    /// The pass running, with the task that waits for it.
    pass: RefCell<Option<(glib::JoinHandle<()>, gio::Subprocess)>>,
    /// The second tick, only while the pass listens.
    tick: RefCell<Option<glib::SourceId>>,
    elapsed: Cell<u32>,
    cancelling: Cell<bool>,
}

/// A vertical page of `spacing`, its children centered.
fn page(spacing: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(spacing)
        .margin_top(12)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build()
}

/// A wrapped label of `text` with `classes`, centered when `centered`.
fn text(text: &str, classes: &[&str], centered: bool) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .css_classes(classes)
        .build();
    if centered {
        label.set_justify(gtk::Justification::Center);
    } else {
        label.set_xalign(0.0);
    }
    label
}

/// An icon `name` of 64 pixels, `class` its color.
fn big_icon(name: &str, class: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(64)
        .css_classes([class])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// A tip the person keeps in view.
fn tip(title: &str) -> gtk::Label {
    text(title, &["dim-label", "caption-heading"], true)
}

/// "%(elapsed)d of %(total)d seconds", as the microphone app says it.
fn seconds_text(elapsed: u32) -> String {
    gettextrs::ngettext(
        "{elapsed} of {total} second",
        "{elapsed} of {total} seconds",
        PASS_SECONDS,
    )
    .replace("{elapsed}", &elapsed.to_string())
    .replace("{total}", &PASS_SECONDS.to_string())
}

/// Before the pass: what it does, the microphone, and Start.
fn prepare_page(device: &str) -> (gtk::Box, gtk::Button) {
    let body = page(14);
    body.append(&text(
        &tr("Adjust the volume for your voice"),
        &["title-1"],
        false,
    ));
    body.append(&text(
        &tr("Speak normally for a few seconds. The program will set the volume for this microphone."),
        &["dim-label"],
        false,
    ));
    let microphone = adw::ActionRow::builder()
        .title(device)
        .use_markup(false)
        .activatable(false)
        .build();
    microphone.add_prefix(&gtk::Image::from_icon_name(
        "audio-input-microphone-symbolic",
    ));
    let group = adw::PreferencesGroup::builder()
        .title(tr("Microphone"))
        .build();
    group.add(&microphone);
    body.append(&group);
    body.append(&tip(&tr(
        "Speak at the volume and distance you normally use in calls and recordings.",
    )));
    let start = gtk::Button::builder()
        .label(tr("Start"))
        .css_classes(["pill", "suggested-action"])
        .build();
    body.append(&start);
    (body, start)
}

/// While the pass listens: the seconds gone and Cancel.
fn listening_page() -> (
    gtk::Box,
    gtk::Label,
    gtk::ProgressBar,
    gtk::Label,
    gtk::Button,
) {
    let body = page(12);
    body.append(&text(&tr("Speak normally"), &["title-1"], true));
    body.append(&text(
        &tr("The program is listening to your voice to set the ideal volume for this microphone."),
        &["dim-label"],
        true,
    ));
    body.append(&big_icon("audio-input-microphone-symbolic", "accent"));
    let hearing = text(&tr("Listening to your voice"), &["heading"], true);
    body.append(&hearing);
    let progress = gtk::ProgressBar::new();
    progress.update_property(&[gtk::accessible::Property::Label(&tr(
        "Listening to your voice",
    ))]);
    body.append(&progress);
    let time = text(&seconds_text(0), &["dim-label", "numeric"], true);
    body.append(&time);
    body.append(&tip(&tr(
        "Speak at the volume and distance you normally use.",
    )));
    let cancel = gtk::Button::builder()
        .label(tr("Cancel"))
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    body.append(&cancel);
    (body, hearing, progress, time, cancel)
}

/// After a pass that set the volume: Done and Adjust again.
fn adjusted_page() -> (gtk::Box, gtk::Button, gtk::Button) {
    let body = page(14);
    body.append(&big_icon("object-select-symbolic", "success"));
    body.append(&text(
        &tr("Your microphone is adjusted"),
        &["title-1"],
        true,
    ));
    body.append(&text(
        &tr("The volume was set for your voice and this microphone."),
        &["dim-label"],
        true,
    ));
    let ready = adw::ActionRow::builder()
        .title(tr("Ready to use"))
        .subtitle(tr("You can test your voice or finish now."))
        .activatable(false)
        .build();
    ready.add_prefix(&gtk::Image::from_icon_name("audio-volume-high-symbolic"));
    let group = adw::PreferencesGroup::new();
    group.add(&ready);
    body.append(&group);
    let done = gtk::Button::builder()
        .label(tr("Done"))
        .css_classes(["pill", "suggested-action"])
        .build();
    let again = gtk::Button::builder()
        .label(tr("Adjust again"))
        .css_classes(["pill"])
        .build();
    let buttons = gtk::Box::builder()
        .spacing(12)
        .halign(gtk::Align::Center)
        .homogeneous(true)
        .build();
    buttons.append(&done);
    buttons.append(&again);
    body.append(&buttons);
    (body, done, again)
}

/// After a pass that did not: why, and Try again.
fn failed_page() -> (gtk::Box, gtk::Label, gtk::Button) {
    let body = page(12);
    body.append(&big_icon("dialog-warning-symbolic", "warning"));
    body.append(&text(
        &tr("I could not adjust the microphone"),
        &["title-1"],
        true,
    ));
    body.append(&text(
        &tr("Check that the right microphone is selected and try again while speaking normally."),
        &["dim-label"],
        true,
    ));
    let cause = text("", &["caption", "dim-label"], true);
    cause.set_selectable(true);
    body.append(&cause);
    let again = gtk::Button::builder()
        .label(tr("Try again"))
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    body.append(&again);
    (body, cause, again)
}

/// What a pass that exited `succeeded`, having printed `stdout` and
/// `stderr`, did: `Ok` when it set the volume, else why not, in the
/// command line's words.
fn outcome(succeeded: bool, stdout: &str, stderr: &str) -> Result<(), String> {
    let said = stderr.trim();
    let said = said.strip_prefix("error: ").unwrap_or(said);
    if !succeeded {
        return Err(if said.is_empty() {
            tr("The microphone app stopped without saying why")
        } else {
            said.to_owned()
        });
    }
    let printed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_default();
    if printed["heard_speech"] == true {
        Ok(())
    } else {
        Err(tr("The microphone app printed no result"))
    }
}

/// Open Ajustar volume over `parent` for the microphone whose `node.name`
/// is `microphone`, named `device`; the levels read again through `client`
/// once a pass sets the volume.
pub(super) fn open(
    parent: &impl IsA<gtk::Widget>,
    microphone: &str,
    device: &str,
    client: &Weak<Client>,
) {
    let (prepare, start) = prepare_page(device);
    let (listening, hearing, progress, time, cancel) = listening_page();
    let (adjusted, done, again) = adjusted_page();
    let (failed, cause, try_again) = failed_page();
    let pages = gtk::Stack::builder().vhomogeneous(false).build();
    for (child, name) in [
        (&prepare, PREPARE),
        (&listening, LISTENING),
        (&adjusted, ADJUSTED),
        (&failed, FAILED),
    ] {
        pages.add_named(child, Some(name));
    }
    let dialog = Dialog::builder(Some(parent))
        .title(tr("Adjust volume"))
        .content_width(520)
        .content_height(520)
        .child(&content(&pages))
        .build();
    let calibration = Rc::new(Calibration {
        dialog: dialog.downgrade(),
        pages,
        start,
        hearing,
        progress,
        time,
        cancel,
        done,
        cause,
        try_again,
        microphone: microphone.to_owned(),
        client: client.clone(),
        pass: RefCell::default(),
        tick: RefCell::default(),
        elapsed: Cell::new(0),
        cancelling: Cell::new(false),
    });
    calibration.connect(&again);
    dialog.connect_closed(move |_| calibration.stop());
    dialog.present();
}

/// The dialog's content: its header over `pages`, which scroll when the
/// window is short.
fn content(pages: &gtk::Stack) -> adw::ToolbarView {
    let clamp = adw::Clamp::builder().maximum_size(520).child(pages).build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&clamp)
        .build();
    let root = adw::ToolbarView::new();
    root.add_top_bar(&adw::HeaderBar::new());
    root.set_content(Some(&scrolled));
    root
}

/// Start `calibrate quick` of the microphone app's command line for
/// `microphone`.
fn start_pass(microphone: &str) -> Result<gio::Subprocess, String> {
    let program = tool::beside(tool::MICROPHONE_CLI).map_err(|error| error.to_string())?;
    let argv = [
        program.as_os_str(),
        "calibrate".as_ref(),
        "quick".as_ref(),
        microphone.as_ref(),
    ];
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    gio::Subprocess::newv(&argv, flags).map_err(|error| error.message().to_owned())
}

/// What `pass` did, once it ended.
async fn pass_outcome(pass: gio::Subprocess) -> Result<(), String> {
    match pass.communicate_utf8_future(None).await {
        Ok((stdout, stderr)) => outcome(
            pass.is_successful(),
            stdout.as_deref().unwrap_or_default(),
            stderr.as_deref().unwrap_or_default(),
        ),
        Err(error) => Err(error.message().to_owned()),
    }
}

impl Calibration {
    /// What Start, Try again and Adjust `again` run, Cancel and Done do.
    fn connect(self: &Rc<Self>, again: &gtk::Button) {
        for button in [&self.start, &self.try_again, again] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(calibration) = weak.upgrade() {
                    calibration.run();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.cancel.connect_clicked(move |_| {
            if let Some(calibration) = weak.upgrade() {
                calibration.stop();
            }
        });
        let shown = self.dialog.clone();
        self.done.connect_clicked(move |_| {
            if let Some(dialog) = shown.upgrade() {
                dialog.close();
            }
        });
    }

    /// Start a pass, and show it listening.
    fn run(self: &Rc<Self>) {
        let pass = match start_pass(&self.microphone) {
            Ok(pass) => pass,
            Err(cause) => return self.show(Err(cause)),
        };
        self.cancelling.set(false);
        self.cancel.set_label(&tr("Cancel"));
        self.cancel.set_sensitive(true);
        self.elapsed.set(0);
        self.show_elapsed();
        self.pages.set_visible_child_name(LISTENING);
        self.cancel.grab_focus();
        let weak = Rc::downgrade(self);
        let tick = glib::timeout_add_seconds_local(1, move || {
            let Some(calibration) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            calibration
                .elapsed
                .set((calibration.elapsed.get() + 1).min(PASS_SECONDS));
            calibration.show_elapsed();
            glib::ControlFlow::Continue
        });
        self.tick.replace(Some(tick));
        let weak = Rc::downgrade(self);
        let task = glib::spawn_future_local({
            let pass = pass.clone();
            async move {
                let result = pass_outcome(pass).await;
                if let Some(calibration) = weak.upgrade() {
                    calibration.pass.replace(None);
                    calibration.finished(result);
                }
            }
        });
        self.pass.replace(Some((task, pass)));
    }

    /// The seconds the pass has listened, and when it is almost over.
    fn show_elapsed(&self) {
        let elapsed = self.elapsed.get();
        self.progress
            .set_fraction((f64::from(elapsed) / f64::from(PASS_SECONDS)).min(0.97));
        self.time.set_text(&seconds_text(elapsed));
        if !self.cancelling.get() {
            self.hearing.set_text(&if elapsed + 1 >= PASS_SECONDS {
                tr("Almost done, keep talking")
            } else {
                tr("Listening to your voice")
            });
        }
    }

    /// Cancel a pass that listens: it puts the volume back, then the dialog
    /// closes. Nothing when none runs.
    fn stop(&self) {
        let pass = self.pass.borrow();
        let Some((_, pass)) = pass.as_ref() else {
            return;
        };
        self.cancelling.set(true);
        self.cancel.set_label(&tr("Cancelling…"));
        self.cancel.set_sensitive(false);
        self.hearing.set_text(&tr("Cancelling…"));
        pass.send_signal(libc::SIGTERM);
    }

    /// The pass ended with `result`.
    fn finished(&self, result: Result<(), String>) {
        if let Some(tick) = self.tick.take() {
            big_gtk_kit::source::remove(tick);
        }
        if result.is_ok() {
            refresh(&self.client);
        } else if self.cancelling.get() {
            if let Some(dialog) = self.dialog.upgrade() {
                dialog.close();
            }
            return;
        }
        self.show(result);
    }

    /// Show what a pass gave, and say it to a screen reader.
    fn show(&self, result: Result<(), String>) {
        let (page, said, focus) = match result {
            Ok(()) => {
                self.progress.set_fraction(1.0);
                (ADJUSTED, tr("Your microphone is adjusted"), &self.done)
            }
            Err(cause) => {
                self.cause.set_text(&cause);
                (
                    FAILED,
                    tr("I could not adjust the microphone"),
                    &self.try_again,
                )
            }
        };
        self.pages.set_visible_child_name(page);
        focus.grab_focus();
        crate::announce(&self.pages, &said);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each exit of `calibrate` against what the dialog shows. Oracle: the
    /// command line prints its report and exits 0 only once it saved a
    /// pass that heard speech, and says why on stderr otherwise.
    #[test]
    fn pass_outcomes() {
        let heard = r#"{"device":"mic","volume":1.4,"heard_speech":true,"volume_restored":false}"#;
        let silent = r#"{"device":"mic","volume":1.0,"heard_speech":false,"volume_restored":true}"#;
        assert_eq!(outcome(true, heard, ""), Ok(()));
        assert_eq!(
            outcome(
                false,
                silent,
                "error: no speech was heard; nothing was saved\n"
            ),
            Err("no speech was heard; nothing was saved".to_owned())
        );
        assert_eq!(
            outcome(false, "", ""),
            Err("The microphone app stopped without saying why".to_owned())
        );
        for printed in ["", "{broken", silent] {
            assert_eq!(
                outcome(true, printed, ""),
                Err("The microphone app printed no result".to_owned()),
                "{printed}"
            );
        }
    }
}
