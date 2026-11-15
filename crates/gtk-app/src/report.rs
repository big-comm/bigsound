//! The diagnostic report: `bigsound doctor`, run beside the window without
//! holding it up, in a dialog whose text can be copied into a bug report.
//!
//! The doctor's contract: plain English text, a `version` line, a `system`
//! line, then one line per check starting `ok       ` or `problem  `; exit
//! status 0 when no check found a problem, 1 when one did.
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;

/// What a run of the doctor gave.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// It ran its checks: the report and how many problems it lists.
    Report { text: String, problems: usize },
    /// It did not run, or ended another way: why, and what it printed.
    Failed { cause: String, text: String },
}

/// Read the doctor's exit status (`None` when a signal ended it) and its
/// output. Status 1 with no problem line is a failure of the command
/// itself, not a report.
fn outcome(status: Option<i32>, stdout: String, stderr: String) -> Outcome {
    let problems = stdout
        .lines()
        .filter(|line| line.starts_with("problem  "))
        .count();
    let printed = || {
        [stdout.trim_end(), stderr.trim_end()]
            .iter()
            .filter(|text| !text.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    };
    match status {
        Some(0) if problems == 0 => Outcome::Report {
            text: stdout,
            problems,
        },
        Some(1) if problems > 0 => Outcome::Report {
            text: stdout,
            problems,
        },
        Some(status) => Outcome::Failed {
            cause: tr("it ended with status {status}").replace("{status}", &status.to_string()),
            text: printed(),
        },
        None => Outcome::Failed {
            cause: tr("it was stopped before it finished"),
            text: printed(),
        },
    }
}

/// Start `bigsound doctor`, the command beside the window's own
/// executable, as the daemon finds the window beside its own. Starting a
/// process does not wait for it.
fn start_doctor() -> Result<gio::Subprocess, String> {
    let window = std::env::current_exe().map_err(|error| error.to_string())?;
    let program = window.with_file_name("bigsound");
    let argv = [program.as_os_str(), "doctor".as_ref()];
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    gio::Subprocess::newv(&argv, flags).map_err(|error| error.message().to_owned())
}

/// The doctor's output once it has exited, read without blocking.
async fn doctor_outcome(doctor: gio::Subprocess) -> Outcome {
    let (stdout, stderr) = match doctor.communicate_utf8_future(None).await {
        Ok((stdout, stderr)) => (
            stdout.map(String::from).unwrap_or_default(),
            stderr.map(String::from).unwrap_or_default(),
        ),
        Err(error) => {
            doctor.force_exit();
            return Outcome::Failed {
                cause: error.message().to_owned(),
                text: String::new(),
            };
        }
    };
    if let Err(error) = doctor.wait_future().await {
        return Outcome::Failed {
            cause: error.message().to_owned(),
            text: stdout,
        };
    }
    let status = doctor.has_exited().then(|| doctor.exit_status());
    outcome(status, stdout, stderr)
}

/// The dialog's content: "checking" while the doctor runs, then the
/// summary over the report, and Copy in the header.
struct View {
    root: adw::ToolbarView,
    pages: gtk::Stack,
    summary: gtk::Label,
    text: gtk::TextView,
    copy: gtk::Button,
}

/// What the dialog shows while the doctor runs.
fn checking_page() -> gtk::Box {
    let checking = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .valign(gtk::Align::Center)
        .build();
    checking.append(
        &adw::Spinner::builder()
            .width_request(32)
            .height_request(32)
            .build(),
    );
    checking.append(&gtk::Label::new(Some(&tr(
        "Checking the sound installation…",
    ))));
    checking
}

impl View {
    fn new() -> Self {
        let copy = gtk::Button::builder()
            .label(tr("Copy"))
            .sensitive(false)
            .build();
        let header = adw::HeaderBar::new();
        header.pack_start(&copy);
        let summary = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["heading"])
            .build();
        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(8)
            .right_margin(8)
            .build();
        text.update_property(&[gtk::accessible::Property::Label(&tr("Diagnostic report"))]);
        let scrolled = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&text)
            .css_classes(["card"])
            .build();
        let report = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(6)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        report.append(&summary);
        report.append(&scrolled);
        let pages = gtk::Stack::new();
        pages.add_named(&checking_page(), Some("checking"));
        pages.add_named(&report, Some("report"));
        let root = adw::ToolbarView::new();
        root.add_top_bar(&header);
        root.set_content(Some(&pages));
        View {
            root,
            pages,
            summary,
            text,
            copy,
        }
    }

    /// Show what the doctor gave, and say it to a screen reader.
    fn show(&self, outcome: Outcome) {
        let (summary, text, failed) = match outcome {
            Outcome::Report { text, problems: 0 } => (tr("No problem found"), text, false),
            Outcome::Report { text, problems } => (
                gettextrs::ngettext(
                    "{count} problem found",
                    "{count} problems found",
                    u32::try_from(problems).unwrap_or(u32::MAX),
                )
                .replace("{count}", &problems.to_string()),
                text,
                false,
            ),
            Outcome::Failed { cause, text } => (
                tr("The diagnostic did not run: {cause}").replace("{cause}", &cause),
                text,
                true,
            ),
        };
        crate::processing::set_class(&self.summary, "error", failed);
        self.summary.set_text(&summary);
        self.text.buffer().set_text(&text);
        self.copy.set_sensitive(!text.is_empty());
        self.pages.set_visible_child_name("report");
        if self.copy.is_sensitive() {
            self.copy.grab_focus();
        }
        crate::announce(&self.copy, &summary);
    }
}

/// Open the report over `parent` and run the doctor for it. Closing the
/// dialog stops a doctor still running.
pub fn open_report(parent: &impl IsA<gtk::Widget>) {
    let view = View::new();
    let dialog = Dialog::builder(Some(parent))
        .title(tr("Diagnostic report"))
        .content_width(680)
        .content_height(560)
        .child(&view.root)
        .build();
    let text = view.text.downgrade();
    view.copy.connect_clicked(move |copy| {
        if let Some(text) = text.upgrade() {
            let buffer = text.buffer();
            copy.clipboard().set_text(&buffer.text(
                &buffer.start_iter(),
                &buffer.end_iter(),
                false,
            ));
            copy.set_label(&tr("Copied"));
        }
    });
    match start_doctor() {
        Ok(doctor) => {
            let running = glib::spawn_future_local({
                let doctor = doctor.clone();
                async move { view.show(doctor_outcome(doctor).await) }
            });
            // A doctor still running when the dialog closes is stopped, and
            // its result never reaches the dialog's next opening.
            dialog.connect_closed(move |_| {
                running.abort();
                doctor.force_exit();
            });
        }
        Err(cause) => view.show(Outcome::Failed {
            cause,
            text: String::new(),
        }),
    }
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: &str = "version  BigSound 0.7.3, PipeWire 1.4.9, WirePlumber 0.5.12\n\
                         system   BigLinux, Linux 6.18, desktop KDE\n\
                         ok       the WirePlumber script is installed\n";
    const TWO: &str = "version  BigSound 0.7.3, PipeWire 1.4.9, WirePlumber 0.5.12\n\
                       system   BigLinux, Linux 6.18, desktop KDE\n\
                       problem  the WirePlumber script is missing\n\
                       ok       the plugins load\n\
                       problem  WirePlumber did not load BigSound's configuration\n";

    /// Each exit of the doctor against the report it printed. Oracle: the
    /// contract in this module's doc.
    #[test]
    fn doctor_outcomes() {
        let report = |status, stdout: &str| outcome(status, stdout.to_owned(), String::new());
        assert_eq!(
            report(Some(0), CLEAN),
            Outcome::Report {
                text: CLEAN.to_owned(),
                problems: 0
            }
        );
        assert_eq!(
            report(Some(1), TWO),
            Outcome::Report {
                text: TWO.to_owned(),
                problems: 2
            }
        );
        // Status 1 without a problem line is the command failing, as is any
        // other status, a report claiming none with problems in it, or a
        // signal.
        for (status, stdout) in [
            (Some(1), CLEAN),
            (Some(2), ""),
            (Some(0), TWO),
            (None, CLEAN),
        ] {
            assert!(
                matches!(report(status, stdout), Outcome::Failed { .. }),
                "{status:?}"
            );
        }
        let failed = outcome(
            Some(2),
            String::new(),
            "error: unknown command\n".to_owned(),
        );
        assert_eq!(
            failed,
            Outcome::Failed {
                cause: String::from("it ended with status 2"),
                text: String::from("error: unknown command"),
            }
        );
    }
}
