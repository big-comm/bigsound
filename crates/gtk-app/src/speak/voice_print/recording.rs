//! "Gravar a sua voz": the dialog in which the microphone app's
//! `voice-print record` learns the person's voice from one microphone,
//! with its level, the seconds of voice it holds out of those it wants,
//! and Cancelar; then Usar or Gravar de novo, or why it failed with Tentar
//! de novo. The command runs with its input held open: Cancelar, closing
//! the dialog or the window going closes that input and sends SIGTERM, on
//! which it stops and keeps the voice there was; the task that reads it
//! waits for it to exit.
use crate::devices::calibration;
use crate::meter::{Meter, Size};
use crate::tr;
use big_gtk_kit::dialog::{Dialog, WeakDialog};
use bigsound_audio::GlobalId;
use gtk::prelude::*;
use gtk::{gio, glib};
use serde::Deserialize;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The longest line of the command's output taken: its steps are short.
const LINE_LIMIT: usize = 4096;

/// What is read of the command's stderr.
const STDERR_LIMIT: usize = 64 * 1024;

/// The pages, by name.
const LISTENING: &str = "listening";
const SAVED: &str = "saved";
const FAILED: &str = "failed";

/// One line of `voice-print record`'s output.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "step", rename_all = "lowercase")]
enum Step {
    Preparing,
    Listening {
        voice_seconds: f64,
        wanted_seconds: f64,
        #[serde(default)]
        too_quiet: bool,
    },
    Saved,
    Failed {
        cause: String,
        #[serde(default)]
        message: Option<String>,
    },
}

/// How a recording ended.
#[derive(Clone, Debug, PartialEq)]
enum Ended {
    Saved,
    Cancelled,
    /// It failed: what to tell the person, and the command's own words to
    /// copy, when it said any.
    Failed(String, Option<String>),
}

/// The complete lines of output that arrive in pieces.
#[derive(Default)]
struct Lines {
    pending: Vec<u8>,
}

impl Lines {
    /// The lines `bytes` complete; `None` once a line passes
    /// [`LINE_LIMIT`].
    fn push(&mut self, bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
        self.pending.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if line.len() > LINE_LIMIT {
                return None;
            }
            lines.push(line);
        }
        (self.pending.len() <= LINE_LIMIT).then_some(lines)
    }
}

/// The step `line` tells, `None` for a line that is no step.
fn step(line: &[u8]) -> Option<Step> {
    serde_json::from_slice(line).ok()
}

/// How the recording ended, from the `last` step it told, whether it
/// exited `succeeded`, and its `stderr`.
fn ended(last: Option<&Step>, succeeded: bool, stderr: &str) -> Ended {
    let said = stderr.trim();
    let said = said.strip_prefix("error: ").unwrap_or(said);
    let said = (!said.is_empty()).then(|| said.to_owned());
    match last {
        Some(Step::Saved) if succeeded => Ended::Saved,
        Some(Step::Failed { cause, .. }) if cause == "cancelled" => Ended::Cancelled,
        Some(Step::Failed { cause, .. }) if cause == "voice-too-short" => Ended::Failed(
            tr("BigSound heard too little of your voice. Read the text aloud, close to the microphone, and try again."),
            None,
        ),
        Some(Step::Failed {
            message: Some(message),
            ..
        }) => Ended::Failed(
            tr("Something went wrong while recording your voice."),
            Some(message.clone()),
        ),
        _ => Ended::Failed(
            tr("Something went wrong while recording your voice."),
            Some(said.unwrap_or_else(|| tr("The microphone app stopped without saying why"))),
        ),
    }
}

/// What the dialog shows and the recording it runs.
struct Recording {
    dialog: WeakDialog,
    pages: gtk::Stack,
    meter: Meter,
    progress: gtk::ProgressBar,
    hearing: gtk::Label,
    cancel: gtk::Button,
    use_it: gtk::Button,
    cause: gtk::Label,
    detail: gtk::Label,
    try_again: gtk::Button,
    /// The microphone recorded: its node, for the levels, and `node.name`.
    microphone: (GlobalId, String),
    /// Runs each time a voice is saved.
    saved: Rc<dyn Fn()>,
    /// The command running.
    process: RefCell<Option<gio::Subprocess>>,
    cancelling: Cell<bool>,
    /// Said last of the voice heard: too quiet or not.
    quiet: Cell<Option<bool>>,
}

thread_local! {
    /// The recording open: one voice is kept per account, so one at a time.
    static OPEN: RefCell<Weak<Recording>> = const { RefCell::new(Weak::new()) };
}

/// A reading of the sound arriving at `node`, which the open recording's
/// meter shows when it records that microphone.
pub(crate) fn level(node: GlobalId, peak: f32) {
    if let Some(recording) = OPEN.with_borrow(Weak::upgrade) {
        if recording.microphone.0 == node {
            recording.meter.take(peak);
        }
    }
}

/// A vertical page, its children centered.
fn page() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .valign(gtk::Align::Center)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build()
}

/// A wrapped, centered label of `text` with `classes`.
fn centered(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(classes)
        .build()
}

/// A pill button labeled `label`.
fn pill(label: &str, classes: &[&str]) -> gtk::Button {
    let button = gtk::Button::builder().label(label).build();
    button.add_css_class("pill");
    for class in classes {
        button.add_css_class(class);
    }
    button
}

/// While it records: what to do, the text to read, the level, the voice
/// held, what it hears and Cancelar.
fn listening_page() -> (gtk::Box, Meter, gtk::ProgressBar, gtk::Label, gtk::Button) {
    let body = page();
    body.append(&centered(
        &tr("BigSound learns your voice to remove the others. Read aloud, alone, for about 8 seconds."),
        &["dim-label"],
    ));
    let read = gtk::Label::builder()
        .label(tr("“Today is a beautiful day. I will read this text calmly, in my usual voice, so the computer learns how I speak.”"))
        .wrap(true)
        .xalign(0.0)
        .selectable(true)
        .css_classes(["voice-print-read"])
        .build();
    body.append(&read);
    let meter = Meter::new(Size::Page, &tr("Waiting for your voice"));
    meter.update_property(&[gtk::accessible::Property::Label(&tr("Level of your voice"))]);
    body.append(&meter);
    let progress = gtk::ProgressBar::new();
    progress.update_property(&[gtk::accessible::Property::Label(&tr("Recorded voice"))]);
    body.append(&progress);
    let hearing = centered(&tr("Getting the microphone ready…"), &["dim-label"]);
    hearing.set_accessible_role(gtk::AccessibleRole::Status);
    body.append(&hearing);
    let cancel = pill(&tr("Cancel"), &[]);
    cancel.set_halign(gtk::Align::Center);
    body.append(&cancel);
    (body, meter, progress, hearing, cancel)
}

/// Once the voice is saved: Usar and Gravar de novo.
fn saved_page() -> (gtk::Box, gtk::Button, gtk::Button) {
    let body = page();
    body.append(&calibration::big_icon("object-select-symbolic", "success"));
    body.append(&centered(&tr("Your voice was recorded"), &["title-2"]));
    body.append(&centered(
        &tr(
            "From now on, only your voice gets through. The recording stays on this computer only.",
        ),
        &["dim-label"],
    ));
    let use_it = pill(&tr("Use"), &["suggested-action"]);
    super::named(&use_it, &tr("Use Only my voice"));
    let again = pill(&tr("Record again"), &[]);
    super::named(&again, &tr("Record your voice again"));
    let buttons = gtk::Box::builder()
        .spacing(12)
        .halign(gtk::Align::Center)
        .homogeneous(true)
        .build();
    buttons.append(&use_it);
    buttons.append(&again);
    body.append(&buttons);
    (body, use_it, again)
}

/// After a recording that failed: why, the command's words, Tentar de
/// novo.
fn failed_page() -> (gtk::Box, gtk::Label, gtk::Label, gtk::Button) {
    let body = page();
    body.append(&calibration::big_icon("dialog-warning-symbolic", "warning"));
    body.append(&centered(&tr("Your voice was not recorded"), &["title-2"]));
    let cause = centered("", &[]);
    body.append(&cause);
    let detail = centered("", &["caption", "dim-label"]);
    detail.set_selectable(true);
    body.append(&detail);
    let again = pill(&tr("Try again"), &["suggested-action"]);
    again.set_halign(gtk::Align::Center);
    body.append(&again);
    (body, cause, detail, again)
}

/// Open "Gravar a sua voz" over `parent` and record `microphone`, its node
/// and `node.name`. `saved` runs once a voice is saved; Usar runs `use_it`.
pub(crate) fn open(
    parent: &impl IsA<gtk::Widget>,
    microphone: (GlobalId, String),
    saved: Rc<dyn Fn()>,
    use_it: Rc<dyn Fn()>,
) {
    let (listening, meter, progress, hearing, cancel) = listening_page();
    let (saved_body, use_button, again) = saved_page();
    let (failed, cause, detail, try_again) = failed_page();
    let pages = gtk::Stack::new();
    pages.add_named(&listening, Some(LISTENING));
    pages.add_named(&saved_body, Some(SAVED));
    pages.add_named(&failed, Some(FAILED));
    let dialog = Dialog::builder(Some(parent))
        .title(tr("Record your voice"))
        .content_width(480)
        // About the listening page's height: the dialog does not follow its
        // pages' heights as they change, and the shorter ones center in it.
        .content_height(380)
        .child(&calibration::content(&pages))
        .build();
    let recording = Rc::new(Recording {
        dialog: dialog.downgrade(),
        pages,
        meter,
        progress,
        hearing,
        cancel,
        use_it: use_button,
        cause,
        detail,
        try_again,
        microphone,
        saved,
        process: RefCell::default(),
        cancelling: Cell::new(false),
        quiet: Cell::new(None),
    });
    OPEN.set(Rc::downgrade(&recording));
    recording.connect(&again, use_it);
    let shown = recording.clone();
    dialog.connect_closed(move |_| shown.stop());
    dialog.present();
    recording.run();
}

/// Read what `process` tells until it exits, each step shown while
/// `recording` is open, and how it ended.
async fn follow(recording: Weak<Recording>, process: gio::Subprocess) -> Ended {
    let mut lines = Lines::default();
    let mut last = None;
    if let Some(stdout) = process.stdout_pipe() {
        loop {
            let bytes = match stdout
                .read_bytes_future(LINE_LIMIT, glib::Priority::DEFAULT)
                .await
            {
                Ok(bytes) if !bytes.is_empty() => bytes,
                _ => break,
            };
            let Some(complete) = lines.push(&bytes) else {
                if let Some(recording) = recording.upgrade() {
                    recording.stop();
                }
                last = None;
                break;
            };
            for told in complete.iter().filter_map(|line| step(line)) {
                if let Some(recording) = recording.upgrade() {
                    recording.show_step(&told);
                }
                last = Some(told);
            }
        }
    }
    let said = match process.stderr_pipe() {
        Some(pipe) => pipe
            .read_bytes_future(STDERR_LIMIT, glib::Priority::DEFAULT)
            .await
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default(),
        None => String::new(),
    };
    // Its exit status; an error here leaves the outcome to what it printed.
    let _ = process.wait_future().await;
    ended(last.as_ref(), process.is_successful(), &said)
}

impl Recording {
    /// What Cancelar, Usar, Gravar de novo `again` and Tentar de novo do.
    fn connect(self: &Rc<Self>, again: &gtk::Button, use_it: Rc<dyn Fn()>) {
        for button in [again, &self.try_again] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(recording) = weak.upgrade() {
                    recording.run();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.cancel.connect_clicked(move |_| {
            if let Some(recording) = weak.upgrade() {
                recording.stop();
            }
        });
        let shown = self.dialog.clone();
        self.use_it.connect_clicked(move |_| {
            use_it();
            if let Some(dialog) = shown.upgrade() {
                dialog.close();
            }
        });
    }

    /// Start recording, and show it listening.
    fn run(self: &Rc<Self>) {
        let flags = gio::SubprocessFlags::STDIN_PIPE
            | gio::SubprocessFlags::STDOUT_PIPE
            | gio::SubprocessFlags::STDERR_PIPE;
        let started = crate::microphone_cli(&["voice-print", "record", &self.microphone.1], flags);
        let process = match started {
            Ok(process) => process,
            Err(cause) => {
                return self.finished(&Ended::Failed(
                    tr("Something went wrong while recording your voice."),
                    Some(cause),
                ))
            }
        };
        self.cancelling.set(false);
        self.quiet.set(None);
        self.cancel.set_label(&tr("Cancel"));
        self.cancel.set_sensitive(true);
        self.progress.set_fraction(0.0);
        self.hearing.set_text(&tr("Getting the microphone ready…"));
        self.hearing.remove_css_class("voice-print-quiet");
        self.meter.rest(&tr("Waiting for your voice"));
        self.pages.set_visible_child_name(LISTENING);
        self.cancel.grab_focus();
        self.process.replace(Some(process.clone()));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let ended = follow(weak.clone(), process).await;
            if let Some(recording) = weak.upgrade() {
                recording.process.replace(None);
                recording.finished(&ended);
            }
        });
    }

    /// Show a step the command told while it records.
    fn show_step(&self, told: &Step) {
        let Step::Listening {
            voice_seconds,
            wanted_seconds,
            too_quiet,
        } = *told
        else {
            return;
        };
        if self.cancelling.get() {
            return;
        }
        let fraction = voice_seconds / wanted_seconds;
        self.progress.set_fraction(if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        });
        if self.quiet.replace(Some(too_quiet)) == Some(too_quiet) {
            return;
        }
        let said = if too_quiet {
            self.hearing.add_css_class("voice-print-quiet");
            tr("Speak a little louder")
        } else {
            self.hearing.remove_css_class("voice-print-quiet");
            tr("Listening to your voice…")
        };
        self.hearing.set_text(&said);
        crate::announce(&self.cancel, &said);
    }

    /// End a recording that runs: its input closes and it gets SIGTERM, on
    /// which it stops. Nothing when none runs.
    fn stop(&self) {
        let process = self.process.borrow();
        let Some(process) = process.as_ref() else {
            return;
        };
        self.cancelling.set(true);
        self.cancel.set_label(&tr("Cancelling…"));
        self.cancel.set_sensitive(false);
        if let Some(input) = process.stdin_pipe() {
            // Closing a pipe does not block; SIGTERM stops it either way.
            let _ = input.close(gio::Cancellable::NONE);
        }
        process.send_signal(libc::SIGTERM);
    }

    /// The recording ended as `ended`.
    fn finished(&self, ended: &Ended) {
        let (page, said, focus) = match ended {
            Ended::Saved => {
                (self.saved)();
                (SAVED, tr("Your voice was recorded"), &self.use_it)
            }
            Ended::Failed(cause, detail) if !self.cancelling.get() => {
                self.cause.set_text(cause);
                self.detail.set_text(detail.as_deref().unwrap_or_default());
                self.detail.set_visible(detail.is_some());
                (FAILED, tr("Your voice was not recorded"), &self.try_again)
            }
            Ended::Cancelled | Ended::Failed(..) => {
                if let Some(dialog) = self.dialog.upgrade() {
                    dialog.close();
                }
                return;
            }
        };
        self.pages.set_visible_child_name(page);
        focus.grab_focus();
        crate::announce(focus, &said);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines arrive whole whatever the pieces; one past the limit, ended or
    /// not, stops the reading.
    #[test]
    fn lines_split_and_capped() {
        let mut lines = Lines::default();
        assert_eq!(lines.push(b"{\"step\":"), Some(vec![]));
        assert_eq!(
            lines.push(b"\"preparing\"}\n{\"a\":1}\n{"),
            Some(vec![
                b"{\"step\":\"preparing\"}\n".to_vec(),
                b"{\"a\":1}\n".to_vec()
            ])
        );
        let long = vec![b'x'; LINE_LIMIT + 1];
        assert_eq!(Lines::default().push(&long), None);
        let mut ended = long.clone();
        ended.push(b'\n');
        assert_eq!(Lines::default().push(&ended), None);
        let mut at_limit = vec![b'x'; LINE_LIMIT - 1];
        at_limit.push(b'\n');
        assert_eq!(Lines::default().push(&at_limit), Some(vec![at_limit]));
    }

    /// Oracle: the steps `voice-print record` prints, as its reference in
    /// docs/usuario/linha-de-comando.md lists them; anything else is no
    /// step.
    #[test]
    fn steps_parsed() {
        let listening = br#"{"step":"listening","voice_seconds":2.5,"wanted_seconds":6.0,"elapsed_seconds":4.0,"limit_seconds":20.0,"too_quiet":true}"#;
        assert_eq!(
            step(listening),
            Some(Step::Listening {
                voice_seconds: 2.5,
                wanted_seconds: 6.0,
                too_quiet: true
            })
        );
        assert_eq!(step(br#"{"step":"preparing"}"#), Some(Step::Preparing));
        assert_eq!(
            step(br#"{"step":"saved","voice_seconds":6.0}"#),
            Some(Step::Saved)
        );
        for other in [
            &br#"{"step":"dancing"}"#[..],
            br#"{"step":"listening"}"#,
            b"not json",
            br#"["step"]"#,
        ] {
            assert_eq!(step(other), None, "{}", String::from_utf8_lossy(other));
        }
    }

    /// Each end the command line documents: `saved` exits 0, `failed`
    /// exits 13 (voice-too-short), 14 (cancelled) or 1 (error, with its
    /// message).
    #[test]
    fn recording_ends() {
        let failed = |cause: &str, message: Option<&str>| Step::Failed {
            cause: cause.into(),
            message: message.map(str::to_owned),
        };
        assert_eq!(ended(Some(&Step::Saved), true, ""), Ended::Saved);
        assert_eq!(
            ended(Some(&failed("cancelled", None)), false, ""),
            Ended::Cancelled
        );
        assert!(matches!(
            ended(Some(&failed("voice-too-short", None)), false, "error: x"),
            Ended::Failed(_, None)
        ));
        assert_eq!(
            ended(Some(&failed("error", Some("no microphone"))), false, ""),
            Ended::Failed(
                "Something went wrong while recording your voice.".into(),
                Some("no microphone".into())
            )
        );
        let silent = Ended::Failed(
            "Something went wrong while recording your voice.".into(),
            Some("The microphone app stopped without saying why".into()),
        );
        assert_eq!(ended(None, false, ""), silent);
        assert_eq!(ended(Some(&Step::Saved), false, ""), silent);
        assert_eq!(
            ended(None, false, "error: it broke\n"),
            Ended::Failed(
                "Something went wrong while recording your voice.".into(),
                Some("it broke".into())
            )
        );
    }
}
