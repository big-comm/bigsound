//! The diagnostic report: `bigsound doctor --json`, run beside the window
//! without holding it up, in a dialog that says in plain words whether the
//! sound is all right and, per problem, what is wrong and the action that
//! fixes it. The doctor's own English report, as `bigsound doctor` prints
//! it, waits behind "Ver detalhes técnicos", to copy into a bug report.
use crate::client::Client;
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub(crate) mod doctor;
mod paths;
mod rules;
mod stutter;
mod trouble;

pub use doctor::Fix;
use doctor::{doctor_outcome, microphone_facts, point, start_doctor, Check, Outcome};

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
