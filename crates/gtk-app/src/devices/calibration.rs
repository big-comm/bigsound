//! Adjust volume: the dialog in which the microphone app's calibration
//! pass sets one microphone's volume while the person speaks, its bar
//! filling with the speech the pass hears. It runs `calibrate quick` of the
//! app's command line for that microphone; Cancel, or closing the dialog,
//! sends it SIGTERM, on which the pass puts back the volume it found. A
//! window that goes while it runs leaves the pass to end by itself, which
//! saves what it heard or puts the volume back.
use crate::client::{Client, refresh};
use crate::tr;
use big_gtk_kit::dialog::{Dialog, WeakDialog};
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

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
    cancel: gtk::Button,
    done: gtk::Button,
    cause: gtk::Label,
    try_again: gtk::Button,
    /// The microphone's `node.name`.
    microphone: String,
    client: Weak<Client>,
    /// The pass running, with the task that waits for it.
    pass: RefCell<Option<(glib::JoinHandle<()>, gio::Subprocess)>>,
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
pub(crate) fn big_icon(name: &str, class: &str) -> gtk::Image {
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

/// Before the pass: what it does, the microphone, and Start.
fn prepare_page(device: &str) -> (gtk::Box, gtk::Button) {
    let body = page(14);
    body.append(&text(
        &tr("Adjust the volume for your voice"),
        &["title-1"],
        false,
    ));
    body.append(&text(
        &tr("Talk normally, and keep talking until the bar fills. The program will set the volume for this microphone."),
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

/// While the pass listens: the speech it heard so far and Cancel.
fn listening_page() -> (gtk::Box, gtk::Label, gtk::ProgressBar, gtk::Button) {
    let body = page(12);
    body.append(&text(&tr("Keep talking"), &["title-1"], true));
    body.append(&text(
        &tr("The bar fills while you talk. Only your voice counts: the noise filter and the voice detector are on while the volume is set."),
        &["dim-label"],
        true,
    ));
    body.append(&big_icon("audio-input-microphone-symbolic", "accent"));
    let hearing = text(&tr("Waiting for your voice"), &["heading"], true);
    body.append(&hearing);
    let progress = gtk::ProgressBar::new();
    progress.update_property(&[gtk::accessible::Property::Label(&tr("Voice heard"))]);
    body.append(&progress);
    body.append(&tip(&tr(
        "Speak at the volume and distance you normally use.",
    )));
    let cancel = gtk::Button::builder()
        .label(tr("Cancel"))
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    body.append(&cancel);
    (body, hearing, progress, cancel)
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
    let printed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_default();
    if !succeeded && printed["heard_speech"] == false {
        return Err(tr("No voice was heard while it listened"));
    }
    if !succeeded {
        // The causes biglinux-microphone's calibration words; its other
        // words go to the log.
        return Err(match said {
            "" => tr("The microphone app stopped without saying why"),
            "no speech was heard; nothing was saved" => tr("No voice was heard while it listened"),
            "the microphone sent no audio" => tr("The microphone sent no sound"),
            "microphone audio stalled for 3 seconds" => {
                tr("The microphone's sound stopped for 3 seconds")
            }
            "microphone or meter changed during calibration" => {
                tr("The microphone changed while it listened")
            }
            _ => {
                eprintln!("bigsound-app: adjusting the volume: {said}");
                tr("The microphone app could not adjust the volume")
            }
        });
    }
    if printed["heard_speech"] == true {
        Ok(())
    } else {
        Err(tr("The microphone app printed no result"))
    }
}

/// Open Adjust volume over `parent` for the microphone whose `node.name`
/// is `microphone`, named `device`; the levels read again through `client`
/// once a pass sets the volume.
pub(crate) fn open(
    parent: &impl IsA<gtk::Widget>,
    microphone: &str,
    device: &str,
    client: &Weak<Client>,
) {
    let (prepare, start) = prepare_page(device);
    let (listening, hearing, progress, cancel) = listening_page();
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
        cancel,
        done,
        cause,
        try_again,
        microphone: microphone.to_owned(),
        client: client.clone(),
        pass: RefCell::default(),
        cancelling: Cell::new(false),
    });
    calibration.connect(&again);
    dialog.connect_closed(move |_| calibration.stop());
    dialog.present();
}

/// The dialog's content: its header over `pages`, which scroll when the
/// window is short.
pub(crate) fn content(pages: &gtk::Stack) -> adw::ToolbarView {
    let clamp = adw::Clamp::builder().maximum_size(520).child(pages).build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&clamp)
        .build();
    let root = adw::ToolbarView::new();
    root.add_top_bar(&big_gtk_kit::window_handle::header_bar(
        adw::HeaderBar::builder(),
    ));
    root.set_content(Some(&scrolled));
    root
}

/// Start `calibrate quick` of the microphone app's command line for
/// `microphone`.
fn start_pass(microphone: &str) -> Result<gio::Subprocess, String> {
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    crate::microphone_cli(&["calibrate", "quick", microphone], flags)
}

/// The seconds of speech a `listening` line of `calibrate` tells heard, of
/// the seconds it wants; `None` for its report and anything else.
fn heard(line: &[u8]) -> Option<(f64, f64)> {
    let told: serde_json::Value = serde_json::from_slice(line).ok()?;
    if told["step"] != "listening" {
        return None;
    }
    Some((
        told["voice_seconds"].as_f64()?,
        told["wanted_seconds"].as_f64()?,
    ))
}

/// What `pass` did, once it ended, each speech heard shown on `calibration`
/// meanwhile.
async fn pass_outcome(calibration: Weak<Calibration>, pass: gio::Subprocess) -> Result<(), String> {
    let mut report = Vec::new();
    let whole = crate::command_lines::read_lines(&pass, |line| match heard(line) {
        Some((voice, wanted)) => {
            if let Some(calibration) = calibration.upgrade() {
                calibration.show_heard(voice, wanted);
            }
        }
        None => report = line.to_vec(),
    })
    .await;
    if !whole {
        pass.send_signal(libc::SIGTERM);
    }
    let said = crate::command_lines::read_stderr(&pass).await;
    pass.wait_future()
        .await
        .map_err(|error| error.message().to_owned())?;
    outcome(
        pass.is_successful(),
        &String::from_utf8_lossy(&report),
        &said,
    )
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
        self.progress.set_fraction(0.0);
        self.hearing.set_text(&tr("Waiting for your voice"));
        self.pages.set_visible_child_name(LISTENING);
        self.cancel.grab_focus();
        let weak = Rc::downgrade(self);
        let task = glib::spawn_future_local({
            let pass = pass.clone();
            async move {
                let result = pass_outcome(weak.clone(), pass).await;
                if let Some(calibration) = weak.upgrade() {
                    calibration.pass.replace(None);
                    calibration.finished(result);
                }
            }
        });
        self.pass.replace(Some((task, pass)));
    }

    /// The `voice` seconds of speech the pass heard, of the `wanted` ones.
    fn show_heard(&self, voice: f64, wanted: f64) {
        self.progress.set_fraction((voice / wanted).clamp(0.0, 1.0));
        if !self.cancelling.get() {
            self.hearing.set_text(&if voice >= wanted {
                tr("Setting the volume…")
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

    /// Oracle: the lines `calibrate` prints while it listens, as
    /// biglinux-microphone-cli writes them, and its report, which is none.
    #[test]
    fn speech_heard_read() {
        let line = br#"{"step":"listening","voice_seconds":1.2,"wanted_seconds":3.0}"#;
        assert_eq!(heard(line), Some((1.2, 3.0)));
        let report =
            br#"{"device":"mic","volume":1.4,"heard_speech":true,"volume_restored":false}"#;
        assert_eq!(heard(report), None);
        assert_eq!(heard(b"not json"), None);
    }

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
            Err("No voice was heard while it listened".to_owned())
        );
        // biglinux-microphone's agc/calibration.rs words these causes.
        for (said, shown) in [
            (
                "microphone audio stalled for 3 seconds",
                "The microphone's sound stopped for 3 seconds",
            ),
            (
                "the microphone sent no audio",
                "The microphone sent no sound",
            ),
            (
                "microphone or meter changed during calibration",
                "The microphone changed while it listened",
            ),
            (
                "settings lock: Resource busy",
                "The microphone app could not adjust the volume",
            ),
        ] {
            assert_eq!(
                outcome(false, "", &format!("error: {said}\n")),
                Err(shown.to_owned())
            );
        }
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
