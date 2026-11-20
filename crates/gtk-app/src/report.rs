//! The diagnostic report: `bigsound doctor --json`, run beside the window
//! without holding it up, in a dialog that says in plain words whether the
//! sound is all right and, per problem, what is wrong and the action that
//! fixes it. The doctor's own English report, as `bigsound doctor` prints
//! it, waits behind "Ver detalhes técnicos", to copy into a bug report.
//!
//! The doctor's contract (docs/usuario/linha-de-comando.md, "O relatório em
//! JSON"): one object with the versions, the system, the count of problems
//! and the checks, each with a stable `id`, `status` `ok` or `problem`, its
//! line of the text report and the `values` it read; exit status 0 when no
//! check found a problem, 1 when one did. One run gives both: the text
//! report is the header's two lines and each check's line, rebuilt here as
//! the doctor prints them.
use crate::client::{Client, Command, Failure};
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde::Deserialize;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

mod paths;
mod rules;
mod stutter;
mod trouble;

/// One check of the doctor.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Check {
    id: String,
    status: String,
    /// The check's line of the text report, without its status.
    text: String,
    values: serde_json::Value,
}

/// What `bigsound doctor --json` prints; a field it does not know is `None`.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Doctor {
    bigsound: Option<String>,
    pipewire: Option<String>,
    wireplumber: Option<String>,
    system: Option<String>,
    kernel: Option<String>,
    desktop: Option<String>,
    problems: usize,
    checks: Vec<Check>,
}

impl Doctor {
    /// The text report, as `bigsound doctor` prints it: the version and
    /// system lines, then a line per check, each label in nine columns.
    fn text(&self) -> String {
        let known = |field: &Option<String>| field.clone().unwrap_or_else(|| "unknown".into());
        let mut lines = vec![
            format!(
                "{:<9}BigSound {}, PipeWire {}, WirePlumber {}",
                "version",
                known(&self.bigsound),
                known(&self.pipewire),
                known(&self.wireplumber)
            ),
            format!(
                "{:<9}{}, Linux {}, desktop {}",
                "system",
                known(&self.system),
                known(&self.kernel),
                known(&self.desktop)
            ),
        ];
        for check in &self.checks {
            lines.push(format!("{:<9}{}", check.status, check.text));
        }
        lines.join("\n") + "\n"
    }

    /// The checks that found a problem.
    fn points(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| check.status == "problem")
    }
}

/// What a run of the doctor gave.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// It ran its checks.
    Report(Doctor),
    /// It did not run, or ended another way: why, and what it printed.
    Failed { cause: String, text: String },
}

/// Read the doctor's exit status (`None` when a signal ended it) and its
/// output. Its object must parse and agree with itself and with the
/// status: the count of problems is the checks that found one, and the
/// status is 0 without one and 1 with one. Anything else is a failure of
/// the command, not a report.
fn outcome(status: Option<i32>, stdout: &str, stderr: &str) -> Outcome {
    let printed = || {
        [stdout.trim_end(), stderr.trim_end()]
            .iter()
            .filter(|text| !text.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    };
    let Some(status) = status else {
        return Outcome::Failed {
            cause: tr("it was stopped before it finished"),
            text: printed(),
        };
    };
    let doctor = serde_json::from_str::<Doctor>(stdout)
        .ok()
        .filter(|doctor| {
            doctor.problems == doctor.points().count()
                && status == if doctor.problems == 0 { 0 } else { 1 }
        });
    match doctor {
        Some(doctor) => Outcome::Report(doctor),
        None => Outcome::Failed {
            cause: tr("it ended with status {status}").replace("{status}", &status.to_string()),
            text: printed(),
        },
    }
}

/// What fixes a problem from the dialog or the page's banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Turn processing off and on, which loads every graph anew.
    Reload,
    /// Restart WirePlumber, which loads BigSound's configuration.
    RestartWirePlumber,
    /// Remove the plugins' fault marks, so the graphs holding them load
    /// again.
    TryAgain,
}

impl Fix {
    /// Its button's label.
    pub fn label(self) -> String {
        match self {
            Fix::Reload => tr("Reload"),
            Fix::RestartWirePlumber => tr("Restart WirePlumber"),
            Fix::TryAgain => tr("Try again"),
        }
    }

    /// Carry it out through `client`; Reload leaves processing off when
    /// `enabled` is false.
    pub async fn apply(self, client: &Client, enabled: bool) -> Result<(), Failure> {
        match self {
            Fix::Reload => {
                let mut reload = vec![Command::Enabled(false)];
                if enabled {
                    reload.push(Command::Enabled(true));
                }
                client.call(reload).await
            }
            Fix::RestartWirePlumber => client.restart_wireplumber().await,
            Fix::TryAgain => client.call(vec![Command::ResetFaults]).await,
        }
    }
}

/// A problem with WirePlumber's files, `files.*`, in plain words: one of
/// the three missing, or shadowed by an old copy, or HOME unset.
fn file_point(check: &Check) -> String {
    let missing = check
        .values
        .get("path")
        .is_some_and(serde_json::Value::is_null);
    match check.id.as_str() {
        "files.home" => tr("Your home folder is not set, so your own copies of the configuration were not checked."),
        "files.drop-in" if missing => tr("BigSound's configuration is not installed."),
        "files.drop-in" => tr("An old copy of BigSound's configuration hides the current one."),
        "files.script" if missing => tr("BigSound's processing script is not installed."),
        "files.script" => {
            tr("An old copy of BigSound's processing script hides the current one.")
        }
        "files.voice-script" if missing => {
            tr("The script that highlights the voice is not installed.")
        }
        "files.voice-script" => {
            tr("An old copy of the script that highlights the voice hides the current one.")
        }
        _ => check.text.clone(),
    }
}

/// A problem with the graph of the device in use, `device.graph`, by its
/// `graph` value, and its fix.
fn graph_point(check: &Check) -> (String, Option<Fix>) {
    match check.values.get("graph").and_then(serde_json::Value::as_str) {
        Some("missing") => (
            tr("The device in use plays without BigSound's adjustments."),
            Some(Fix::Reload),
        ),
        Some("mismatched") => (
            tr("Some settings did not reach a sound device."),
            Some(Fix::Reload),
        ),
        Some("unknown") => (
            tr("Whether the device in use plays through BigSound could not be checked."),
            None,
        ),
        Some("unexpected") => (
            tr("The device in use plays the original sound, yet BigSound's processing still runs on it."),
            Some(Fix::RestartWirePlumber),
        ),
        _ => (check.text.clone(), None),
    }
}

/// The plugin label in value `name` of `check`, "" without one.
fn fault_label<'a>(check: &'a Check, name: &str) -> &'a str {
    check
        .values
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

/// A problem in plain words, and its fix where the window has one. An id
/// this build does not know reads as the doctor's English line.
fn point(check: &Check) -> (String, Option<Fix>) {
    let (sentence, fix) = match check.id.as_str() {
        id if id.starts_with("files.") => (file_point(check), None),
        "device.graph" => graph_point(check),
        "pipewire.dump" => (tr("The sound server did not answer."), None),
        "plugins.load" => (tr("Part of BigSound's processing does not load."), None),
        "plugins.search-path" => (
            tr("The sound server does not find part of BigSound's processing."),
            None,
        ),
        "pipewire.ladspa-support" => (
            tr("The pipewire-audio package is missing, so no device is processed."),
            None,
        ),
        "device.fault" => (
            crate::running::device_fault(fault_label(check, "plugin")),
            Some(Fix::TryAgain),
        ),
        "microphone.capturing" => (
            crate::running::microphone_fault(fault_label(check, "fault")),
            Some(Fix::TryAgain),
        ),
        "daemon.fault" | "daemon.failed-modules" => (
            tr("Part of the processing failed, and the sound plays without it."),
            Some(Fix::Reload),
        ),
        "wireplumber.configuration" => (
            tr("WirePlumber has not loaded BigSound's configuration, so no device is processed."),
            Some(Fix::RestartWirePlumber),
        ),
        "device.measurement" => (
            tr("Whether the sound breaks up could not be measured."),
            None,
        ),
        "device.dropouts" => (tr("The sound of a device breaks up now."), None),
        _ => (check.text.clone(), None),
    };
    (sentence, fix)
}

/// What check `microphone.in-use` read, as its four rows say it: the
/// quality chosen, the quality running, the microphone and the estimated
/// latency. A model this window does not know reads as its word.
fn microphone_facts(doctor: &Doctor) -> Option<[String; 4]> {
    let values = &doctor
        .checks
        .iter()
        .find(|check| check.id == "microphone.in-use")?
        .values;
    let text = |name: &str| values.get(name).and_then(serde_json::Value::as_str);
    let quality = |model: &str| crate::programs::quality_name(model).unwrap_or(model.into());
    let none = || tr("None");
    Some([
        text("chosen_model").map_or_else(none, quality),
        text("model").map_or_else(|| tr("Not running"), quality),
        text("description")
            .or_else(|| text("microphone"))
            .map_or_else(none, str::to_owned),
        values
            .get("latency_ms")
            .and_then(serde_json::Value::as_f64)
            .map_or_else(
                || tr("Unknown"),
                |ms| crate::controls::text(ms, crate::controls::Unit::Ms),
            ),
    ])
}

/// Start `bigsound doctor --json`, the command beside the window's own
/// executable, as `bigsound notify-faults` finds the window beside its own. Starting a
/// process does not wait for it.
fn start_doctor() -> Result<gio::Subprocess, String> {
    let window = std::env::current_exe().map_err(|error| error.to_string())?;
    let program = window.with_file_name("bigsound");
    let argv = [program.as_os_str(), "doctor".as_ref(), "--json".as_ref()];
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
    outcome(status, &stdout, &stderr)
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

/// The technical report behind its expander, read only.
fn details() -> (gtk::Expander, gtk::TextView) {
    let text = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .css_classes(["card"])
        .build();
    text.update_property(&[gtk::accessible::Property::Label(&tr("Diagnostic report"))]);
    let expander = gtk::Expander::builder()
        .label(tr("See technical details"))
        .child(&text)
        .build();
    (expander, text)
}

/// How a finding of a page reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Good,
    Bad,
    /// Nothing wrong was seen, with a suspicion worth saying.
    Note,
}

/// A finding: what is true, what it means, and an icon for how it reads.
fn verdict_row(verdict: Verdict, found: &str, meaning: &str) -> adw::ActionRow {
    let (icon, class) = match verdict {
        Verdict::Good => ("object-select-symbolic", "success"),
        Verdict::Bad => ("dialog-warning-symbolic", "warning"),
        Verdict::Note => ("dialog-information-symbolic", "accent"),
    };
    let row = finding_row(found, meaning);
    row.add_prefix(
        &gtk::Image::builder()
            .icon_name(icon)
            .css_classes([class])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row
}

/// A finding still being looked for, with a spinner.
fn asking(found: &str, meaning: &str) -> adw::ActionRow {
    let row = finding_row(found, meaning);
    row.add_prefix(&adw::Spinner::new());
    row
}

fn finding_row(found: &str, meaning: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(found)
        .subtitle(meaning)
        .use_markup(false)
        .title_lines(0)
        .subtitle_lines(0)
        .subtitle_selectable(true)
        .activatable(false)
        .build()
}

/// One measured fact: what it is, what it means and its value.
fn fact(title: &str, subtitle: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .subtitle_lines(0)
        .activatable(false)
        .build();
    row.add_suffix(
        &gtk::Label::builder()
            .label(value)
            .selectable(true)
            .xalign(1.0)
            .css_classes(["dimmed", "numeric"])
            .build(),
    );
    row
}

/// Take every row out of `group`.
fn clear(group: &adw::PreferencesGroup) {
    while let Some(row) = group.row(0) {
        group.remove(&row);
    }
}

/// The column every page of the report lays its content in.
fn column() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build()
}

/// A row that leads somewhere else: `title`, what is there, and the arrow.
fn leading_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .activatable(true)
        .build();
    row.add_suffix(
        &gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    row
}

/// A page of the report under its own header, with the way back.
fn subpage(title: &str, content: &gtk::Box) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(content)
            .build(),
    ));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

/// The dialog's content: "checking" while the doctor runs, then the
/// summary, the points to check, the ways to the other pages, the
/// microphone and the technical details, with Copy and Check again in the
/// header.
struct View {
    root: adw::NavigationView,
    pages: gtk::Stack,
    summary: gtk::Label,
    points: gtk::ListBox,
    microphone: adw::PreferencesGroup,
    /// The microphone group's rows, in the order of [`microphone_facts`].
    facts: [adw::ActionRow; 4],
    /// The rows that open the report's other pages.
    more: adw::PreferencesGroup,
    /// The summary's column, for what a page adds under More checks.
    column: gtk::Box,
    details: gtk::Expander,
    text: gtk::TextView,
    copy: gtk::Button,
    again: gtk::Button,
}

/// The microphone's group, hidden until a report has its check.
fn microphone_group() -> (adw::PreferencesGroup, [adw::ActionRow; 4]) {
    let group = adw::PreferencesGroup::builder()
        .title(tr("Microphone"))
        .description(tr(
            "Latency is an estimate of processing only; it excludes your device and applications.",
        ))
        .visible(false)
        .build();
    let facts = [
        tr("Noise filter quality chosen"),
        tr("Noise filter quality in use"),
        tr("Microphone"),
        tr("Estimated latency"),
    ]
    .map(|title| {
        let row = adw::ActionRow::builder()
            .title(title)
            .use_markup(false)
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        group.add(&row);
        row
    });
    (group, facts)
}

/// The dialog's header bar with Copy and Check again, both waiting for a
/// report.
fn header() -> (adw::HeaderBar, gtk::Button, gtk::Button) {
    let copy = gtk::Button::builder()
        .label(tr("Copy"))
        .tooltip_text(tr("Copies the technical details"))
        .sensitive(false)
        .build();
    let again = gtk::Button::builder()
        .label(tr("Check again"))
        .sensitive(false)
        .build();
    let header = adw::HeaderBar::new();
    header.pack_start(&copy);
    header.pack_start(&again);
    (header, copy, again)
}

impl View {
    fn new() -> Self {
        let (header, copy, again) = header();
        let summary = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["title-3"])
            .build();
        let points = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        points.update_property(&[gtk::accessible::Property::Label(&tr("Points to check"))]);
        let (microphone, facts) = microphone_group();
        let more = adw::PreferencesGroup::builder()
            .title(tr("More checks"))
            .build();
        let (details, text) = details();
        let report = column();
        report.append(&summary);
        report.append(&points);
        report.append(&more);
        report.append(&microphone);
        report.append(&details);
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&report)
            .build();
        let pages = gtk::Stack::new();
        pages.add_named(&checking_page(), Some("checking"));
        pages.add_named(&scrolled, Some("report"));
        let summary_page = adw::ToolbarView::new();
        summary_page.add_top_bar(&header);
        summary_page.set_content(Some(&pages));
        let root = adw::NavigationView::new();
        root.add(
            &adw::NavigationPage::builder()
                .title(tr("Diagnostic report"))
                .child(&summary_page)
                .build(),
        );
        View {
            root,
            pages,
            summary,
            points,
            microphone,
            facts,
            more,
            column: report,
            details,
            text,
            copy,
            again,
        }
    }

    /// A row of More checks, `title` and what it does, that opens `page`.
    fn offer(&self, title: &str, subtitle: &str, page: &adw::NavigationPage) {
        let row = leading_row(title, subtitle);
        let (root, page) = (self.root.downgrade(), page.downgrade());
        row.connect_activated(move |_| {
            if let (Some(root), Some(page)) = (root.upgrade(), page.upgrade()) {
                root.push(&page);
            }
        });
        self.more.add(&row);
    }
}

/// The dialog and the run of the doctor it shows.
struct Report {
    view: View,
    client: Weak<Client>,
    /// The state the window shows, which Recarregar keeps on or off.
    shown: Weak<RefCell<State>>,
    /// The doctor running and the task that waits for it.
    running: RefCell<Option<(glib::JoinHandle<()>, gio::Subprocess)>>,
    stutter: Rc<stutter::Stutter>,
    paths: Rc<paths::Paths>,
    trouble: Rc<trouble::Trouble>,
    rules: Rc<rules::RulesInForce>,
}

impl Report {
    /// Run the doctor, and show what it gives.
    fn run(self: &Rc<Self>) {
        self.stop();
        self.rules.fill();
        self.view.pages.set_visible_child_name("checking");
        self.view.again.set_sensitive(false);
        match start_doctor() {
            Ok(doctor) => {
                let weak = Rc::downgrade(self);
                let task = glib::spawn_future_local({
                    let doctor = doctor.clone();
                    async move {
                        let outcome = doctor_outcome(doctor).await;
                        if let Some(report) = weak.upgrade() {
                            report.running.replace(None);
                            report.show(outcome);
                        }
                    }
                });
                self.running.replace(Some((task, doctor)));
            }
            Err(cause) => self.show(Outcome::Failed {
                cause,
                text: String::new(),
            }),
        }
    }

    /// Stop a doctor still running: its result never reaches the dialog.
    fn stop(&self) {
        if let Some((task, doctor)) = self.running.take() {
            task.abort();
            doctor.force_exit();
        }
    }

    /// Show what the doctor gave, and say it to a screen reader.
    fn show(self: &Rc<Self>, outcome: Outcome) {
        let view = &self.view;
        while let Some(row) = view.points.first_child() {
            view.points.remove(&row);
        }
        let (summary, text, failed) = match outcome {
            Outcome::Report(doctor) => {
                for check in doctor.points() {
                    view.points.append(&self.point_row(check));
                }
                let facts = microphone_facts(&doctor);
                view.microphone.set_visible(facts.is_some());
                for (row, fact) in view.facts.iter().zip(facts.unwrap_or_default()) {
                    row.set_subtitle(&fact);
                }
                let summary = if doctor.problems == 0 {
                    tr("All good with the sound")
                } else {
                    gettextrs::ngettext(
                        "{count} point to check",
                        "{count} points to check",
                        u32::try_from(doctor.problems).unwrap_or(u32::MAX),
                    )
                    .replace("{count}", &doctor.problems.to_string())
                };
                (summary, doctor.text(), false)
            }
            Outcome::Failed { cause, text } => {
                view.microphone.set_visible(false);
                (
                    tr("The diagnostic did not run: {cause}").replace("{cause}", &cause),
                    text,
                    true,
                )
            }
        };
        view.points.set_visible(view.points.first_child().is_some());
        crate::processing::set_class(&view.summary, "error", failed);
        view.summary.set_text(&summary);
        view.text.buffer().set_text(&text);
        view.details.set_visible(!text.is_empty());
        // What did not run is all in the details.
        view.details.set_expanded(failed);
        view.copy.set_sensitive(!text.is_empty());
        view.copy.set_label(&tr("Copy"));
        view.again.set_sensitive(true);
        view.pages.set_visible_child_name("report");
        view.again.grab_focus();
        crate::announce(&view.again, &summary);
    }

    /// A row of the points to check: the problem in plain words, and the
    /// button that fixes it, which checks again once done.
    fn point_row(self: &Rc<Self>, check: &Check) -> adw::ActionRow {
        let (sentence, fix) = point(check);
        let row = adw::ActionRow::builder()
            .title(&sentence)
            .use_markup(false)
            .title_lines(0)
            .activatable(false)
            .build();
        row.add_prefix(
            &gtk::Image::builder()
                .icon_name("dialog-warning-symbolic")
                .css_classes(["warning"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        if let Some(fix) = fix {
            let button = gtk::Button::builder()
                .label(fix.label())
                .valign(gtk::Align::Center)
                .build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                if let Some(report) = weak.upgrade() {
                    report.fix(fix, button);
                }
            });
            row.add_suffix(&button);
        }
        row
    }

    /// Carry out `fix`, then check again; a failure shows over `button`.
    fn fix(self: &Rc<Self>, fix: Fix, button: &gtk::Button) {
        let (Some(client), Some(shown)) = (self.client.upgrade(), self.shown.upgrade()) else {
            return;
        };
        let enabled = shown.borrow().enabled;
        let weak = Rc::downgrade(self);
        let button = button.clone();
        glib::spawn_future_local(async move {
            match fix.apply(&client, enabled).await {
                Ok(()) => {
                    if let Some(report) = weak.upgrade() {
                        report.run();
                    }
                }
                Err(error) => crate::show_error(
                    &button,
                    &tr("Could not apply the change"),
                    &crate::cause(&error),
                ),
            }
        });
    }
}

/// Open the report over `parent` and run the doctor for it; its fixes go
/// through `client`, with the state the window `shown`, and its graph
/// pages draw `audio`'s reading, naming a program as `program_name` does.
/// Closing the dialog stops a doctor or a measurement still running.
/// `troubleshoot` opens it on "Something sounds wrong".
pub fn open_report(
    parent: &impl IsA<gtk::Widget>,
    (client, shown): (&Weak<Client>, &Rc<RefCell<State>>),
    audio: &Weak<crate::audio::Audio>,
    (program_name, troubleshoot): (&crate::silence::ProgramName, bool),
) {
    let view = View::new();
    let stutter = stutter::Stutter::new(client, audio);
    let trouble = trouble::Trouble::new(audio, program_name, (&view.root, &stutter.page));
    let report = Rc::new(Report {
        view,
        client: client.clone(),
        shown: Rc::downgrade(shown),
        running: RefCell::default(),
        stutter,
        paths: paths::Paths::new(audio),
        trouble,
        rules: rules::RulesInForce::new(client, audio),
    });
    report
        .view
        .column
        .insert_child_after(&report.rules.group, Some(&report.view.more));
    // Back on a page, where a rule may have changed since.
    let rules = Rc::downgrade(&report.rules);
    report.view.root.connect_popped(move |_, _| {
        if let Some(rules) = rules.upgrade() {
            rules.fill();
        }
    });
    report.view.offer(
        &tr("Something sounds wrong"),
        &tr("Pick what you hear, and see what this computer says about it"),
        &report.trouble.page,
    );
    report.view.offer(
        &tr("When the sound cuts out"),
        &tr("Watches the sound for five seconds and says what was late"),
        &report.stutter.page,
    );
    report.view.offer(
        &tr("Where the sound goes"),
        &tr("Every path through this computer, from the program to the device"),
        &report.paths.page,
    );
    let dialog = Dialog::builder(Some(parent))
        .title(tr("Diagnostic report"))
        .content_width(680)
        .content_height(560)
        .child(&report.view.root)
        .build();
    let text = report.view.text.downgrade();
    report.view.copy.connect_clicked(move |copy| {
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
    let weak = Rc::downgrade(&report);
    report.view.again.connect_clicked(move |_| {
        if let Some(report) = weak.upgrade() {
            report.run();
        }
    });
    report.run();
    let (root, trouble) = (report.view.root.clone(), report.trouble.page.clone());
    dialog.connect_closed(move |_| {
        report.stop();
        report.stutter.stop();
        report.trouble.stop();
    });
    dialog.present();
    // Under the summary, so Back leads to the rest of the report.
    if let Some(summary) = root.visible_page().filter(|_| troubleshoot) {
        root.replace(&[summary, trouble]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A report of `checks`, as `bigsound doctor --json` prints it.
    fn printed(checks: serde_json::Value) -> String {
        let problems = checks
            .as_array()
            .unwrap()
            .iter()
            .filter(|check| check["status"] == "problem")
            .count();
        json!({
            "bigsound": "0.7.3", "pipewire": "1.6.10", "wireplumber": null,
            "system": "BigLinux", "kernel": "7.2.15-2-big", "desktop": "KDE",
            "problems": problems, "checks": checks,
        })
        .to_string()
    }

    fn check(id: &str, status: &str, text: &str, values: serde_json::Value) -> serde_json::Value {
        json!({"id": id, "status": status, "text": text, "values": values})
    }

    /// Each exit of the doctor against the object it printed. Oracle: the
    /// contract in this module's doc.
    #[test]
    fn doctor_outcomes() {
        let clean = printed(json!([check(
            "files.drop-in",
            "ok",
            "WirePlumber drop-in: ~/.config/x.conf",
            json!({"path": "~/.config/x.conf", "shadowed": []})
        )]));
        let two = printed(json!([
            check(
                "files.script",
                "problem",
                "WirePlumber script: not installed",
                json!({"path": null, "shadowed": []})
            ),
            check("plugins.load", "ok", "plugins: 6 load", json!({"count": 6})),
            check(
                "wireplumber.configuration",
                "problem",
                "WirePlumber has not loaded it",
                json!({})
            ),
        ]));
        let report = |status, stdout: &str| outcome(status, stdout, "");
        assert!(matches!(report(Some(0), &clean), Outcome::Report(doctor) if doctor.problems == 0));
        assert!(matches!(report(Some(1), &two), Outcome::Report(doctor) if doctor.problems == 2));
        // A status that disagrees with the problems, a count that disagrees
        // with the checks, text that is not the object, or a signal, is the
        // command failing.
        let miscounted = two.replace("\"problems\":2", "\"problems\":1");
        for (status, stdout) in [
            (Some(1), clean.as_str()),
            (Some(0), two.as_str()),
            (Some(1), miscounted.as_str()),
            (Some(2), ""),
            (Some(0), "ok       everything\n"),
            (None, clean.as_str()),
        ] {
            assert!(
                matches!(report(status, stdout), Outcome::Failed { .. }),
                "{status:?} {stdout}"
            );
        }
        assert_eq!(
            outcome(Some(2), "", "error: unknown command\n"),
            Outcome::Failed {
                cause: String::from("it ended with status 2"),
                text: String::from("error: unknown command"),
            }
        );
    }

    /// The text report rebuilt from the object. Oracle: the lines of
    /// `bigsound doctor` in docs/usuario/diagnostico.md, a label in nine
    /// columns, "unknown" for what it could not read.
    #[test]
    fn text_report_rebuilt() {
        let Outcome::Report(doctor) = outcome(
            Some(1),
            &printed(json!([
                check(
                    "files.drop-in",
                    "ok",
                    "WirePlumber drop-in: ~/.config/x.conf",
                    json!({})
                ),
                check(
                    "daemon.fault",
                    "problem",
                    "fault: big_loud failed",
                    json!({"plugin": "big_loud"})
                ),
            ])),
            "",
        ) else {
            panic!("the report did not read");
        };
        assert_eq!(
            doctor.text(),
            "version  BigSound 0.7.3, PipeWire 1.6.10, WirePlumber unknown\n\
             system   BigLinux, Linux 7.2.15-2-big, desktop KDE\n\
             ok       WirePlumber drop-in: ~/.config/x.conf\n\
             problem  fault: big_loud failed\n"
        );
    }

    /// The microphone's rows by check `microphone.in-use`. Oracle: its
    /// values in docs/usuario/linha-de-comando.md and the window's names
    /// of the qualities.
    #[test]
    fn microphone_rows_read() {
        let facts = |values: serde_json::Value| {
            let Outcome::Report(doctor) = outcome(
                Some(0),
                &printed(json!([check("microphone.in-use", "ok", "line", values)])),
                "",
            ) else {
                panic!("the report did not read");
            };
            microphone_facts(&doctor)
        };
        assert_eq!(
            facts(
                json!({"microphone": "alsa_input.usb", "description": "USB Mic",
                "chosen_model": "dpdfnet", "model": "dfn3", "latency_ms": 61.24})
            ),
            Some(["High quality", "Light", "USB Mic", "61 ms"].map(String::from))
        );
        assert_eq!(
            facts(json!({"microphone": "alsa_input.usb", "description": null,
                "chosen_model": "dfn3", "model": null, "latency_ms": null})),
            Some(["Light", "Not running", "alsa_input.usb", "Unknown"].map(String::from))
        );
        assert_eq!(
            facts(json!({"microphone": null, "description": null,
                "chosen_model": "future", "model": null, "latency_ms": null}))
            .map(|facts| [facts[0].clone(), facts[2].clone()]),
            Some(["future", "None"].map(String::from))
        );
        let Outcome::Report(without) = outcome(Some(0), &printed(json!([])), "") else {
            panic!("the report did not read");
        };
        assert_eq!(microphone_facts(&without), None);
    }

    /// Each problem's words and fix by its id and values. Oracle: the ids
    /// of docs/usuario/linha-de-comando.md and plan v2's actions; an id
    /// unknown here reads as the doctor's line.
    #[test]
    fn problems_said_with_their_fix() {
        let cases = [
            ("files.script", json!({"path": null}), "BigSound's processing script is not installed.", None),
            ("files.drop-in", json!({"path": null}), "BigSound's configuration is not installed.", None),
            ("files.voice-script", json!({"path": "/usr/x", "shadowed": ["~/x"]}), "An old copy of the script that highlights the voice hides the current one.", None),
            ("daemon.fault", json!({"plugin": "big_loud"}), "Part of the processing failed, and the sound plays without it.", Some(Fix::Reload)),
            ("device.fault", json!({"device": "alsa_output.card", "plugin": "big_eq"}), "Equalizer failed, so the device in use plays without BigSound's processing until you try again.", Some(Fix::TryAgain)),
            ("microphone.capturing", json!({"microphone": "alsa_input.card", "graph": "original", "model": null, "fault": "dpdfnet_native_48hr"}), "Noise filter failed, so the microphone records without its filters until you try again.", Some(Fix::TryAgain)),
            ("wireplumber.configuration", json!({}), "WirePlumber has not loaded BigSound's configuration, so no device is processed.", Some(Fix::RestartWirePlumber)),
            ("device.graph", json!({"graph": "missing"}), "The device in use plays without BigSound's adjustments.", Some(Fix::Reload)),
            ("device.graph", json!({"graph": "unexpected"}), "The device in use plays the original sound, yet BigSound's processing still runs on it.", Some(Fix::RestartWirePlumber)),
            ("pipewire.ladspa-support", json!({}), "The pipewire-audio package is missing, so no device is processed.", None),
            ("a.future-check", json!({}), "the doctor's own line", None),
        ];
        for (id, values, sentence, fix) in cases {
            let check = Check {
                id: id.into(),
                status: "problem".into(),
                text: "the doctor's own line".into(),
                values,
            };
            assert_eq!(point(&check), (sentence.to_owned(), fix), "{id}");
        }
    }
}
