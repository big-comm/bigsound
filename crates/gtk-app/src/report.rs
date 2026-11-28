//! The two dialogs of the main menu that help with a problem. "What is
//! happening?" (`trouble`) is for the person. "Support report",
//! here, is for whoever helps them: where the sound goes, the rules
//! BigSound wrote, and the technical details, which are what `bigsound
//! doctor` found in plain words with its fixes, over the doctor's own
//! English report. Copy copies that report with what identifies the
//! person or the machine taken out, as the text for an AI assistant has it.
use crate::audio::Audio;
use crate::client::Client;
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use bigsound_core::redact::{Identity, redact};
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub(crate) mod doctor;
mod findings;
mod paths;
mod rules;
mod stutter;
mod trouble;

pub use doctor::Fix;
use doctor::{Check, Outcome, doctor_outcome, microphone_facts, point, start_doctor};
pub use trouble::open as open_trouble;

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

/// The doctor's text report, read only.
fn report_text() -> gtk::TextView {
    let text = gtk::TextView::builder()
        .editable(false)
        .accepts_tab(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .css_classes(["card"])
        .build();
    text.update_property(&[gtk::accessible::Property::Label(&tr(
        "Text of the support report",
    ))]);
    text
}

/// How a finding of a page reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Good,
    Bad,
    /// Nothing wrong was seen, with a suspicion worth saying.
    Note,
}

impl Verdict {
    /// Its icon and the style class that colors it.
    fn icon(self) -> (&'static str, &'static str) {
        match self {
            Verdict::Good => ("object-select-symbolic", "success"),
            Verdict::Bad => ("dialog-warning-symbolic", "warning"),
            Verdict::Note => ("dialog-information-symbolic", "accent"),
        }
    }
}

/// A finding: what is true, what it means, and an icon for how it reads.
fn verdict_row(verdict: Verdict, found: &str, meaning: &str) -> adw::ActionRow {
    let (icon, class) = verdict.icon();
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

/// A button showing `icon` before `label`, and the label, for a button the
/// caller names for a screen reader: an `AdwButtonContent` names its button
/// after its own label again each time it enters a window.
fn icon_button(icon: &str, label: &str) -> (gtk::Button, gtk::Label) {
    let word = gtk::Label::new(Some(label));
    let content = gtk::Box::builder().spacing(6).build();
    content.append(
        &gtk::Image::builder()
            .icon_name(icon)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build(),
    );
    content.append(&word);
    let button = gtk::Button::builder()
        .child(&content)
        .valign(gtk::Align::Center)
        .build();
    (button, word)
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
    toolbar.add_top_bar(&big_gtk_kit::window_handle::header_bar(
        adw::HeaderBar::builder(),
    ));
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

/// "Technical details": "checking" while the doctor runs, then the summary,
/// the points to check, the microphone and the doctor's text, with Check
/// again in the header.
struct Details {
    page: adw::NavigationPage,
    pages: gtk::Stack,
    summary: gtk::Label,
    points: gtk::ListBox,
    microphone: adw::PreferencesGroup,
    /// The microphone group's rows, in the order of [`microphone_facts`].
    facts: [adw::ActionRow; 4],
    text: gtk::TextView,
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

impl Details {
    fn new() -> Self {
        let again = gtk::Button::builder()
            .label(tr("Check again"))
            .sensitive(false)
            .build();
        let header = big_gtk_kit::window_handle::header_bar(adw::HeaderBar::builder());
        header.pack_end(&again);
        // A focused label selects all its text: the pointer selects in it.
        let summary = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .focusable(false)
            .css_classes(["title-3"])
            .build();
        let points = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        points.update_property(&[gtk::accessible::Property::Label(&tr("Points to check"))]);
        let (microphone, facts) = microphone_group();
        let text = report_text();
        let report = column();
        report.append(&summary);
        report.append(&points);
        report.append(&microphone);
        report.append(&text);
        let pages = gtk::Stack::new();
        pages.add_named(&checking_page(), Some("checking"));
        pages.add_named(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&report)
                .build(),
            Some("report"),
        );
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&pages));
        Details {
            page: adw::NavigationPage::builder()
                .title(tr("Technical details"))
                .child(&view)
                .build(),
            pages,
            summary,
            points,
            microphone,
            facts,
            text,
            again,
        }
    }
}

/// The report's first page: Copy in the header, what the report is for,
/// the rows that open its pages and the way to the text for an AI.
struct Front {
    root: adw::NavigationView,
    copy: gtk::Button,
    copy_word: gtk::Label,
    /// The rows that open the report's pages.
    pages: gtk::ListBox,
    assistant: adw::ActionRow,
}

/// A boxed list of the report's first page.
fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

impl Front {
    fn new() -> Self {
        let (copy, copy_word) = icon_button("edit-copy-symbolic", &tr("Copy"));
        copy.set_sensitive(false);
        copy.add_css_class("suggested-action");
        copy.update_property(&[gtk::accessible::Property::Label(&tr("Copy the report"))]);
        let header = big_gtk_kit::window_handle::header_bar(adw::HeaderBar::builder());
        header.pack_start(&copy);
        let intro = gtk::Label::builder()
            .label(tr("Copy it and send it to whoever is helping you. Addresses, names and serial numbers leave before it is copied."))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dimmed"])
            .build();
        let pages = boxed_list();
        let assistant = leading_row(
            &tr("No one to help right now?"),
            &tr("Ask an AI for help, with a summary without personal data"),
        );
        let last = boxed_list();
        last.append(&assistant);
        let front = column();
        front.append(&intro);
        front.append(&pages);
        front.append(&last);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&front));
        let root = adw::NavigationView::new();
        root.add(
            &adw::NavigationPage::builder()
                .title(tr("Support report"))
                .child(&view)
                .build(),
        );
        Front {
            root,
            copy,
            copy_word,
            pages,
            assistant,
        }
    }

    /// `row` in the list of pages, opening `page`.
    fn offer(&self, row: &adw::ActionRow, page: &adw::NavigationPage) {
        let (root, page) = (self.root.downgrade(), page.downgrade());
        row.connect_activated(move |_| {
            if let (Some(root), Some(page)) = (root.upgrade(), page.upgrade()) {
                root.push(&page);
            }
        });
        self.pages.append(row);
    }
}

/// What heads the technical details of a report that found `problems`.
fn summary(problems: usize) -> String {
    if problems == 0 {
        return tr("All good with the sound");
    }
    gettextrs::ngettext(
        "{count} point to check",
        "{count} points to check",
        u32::try_from(problems).unwrap_or(u32::MAX),
    )
    .replace("{count}", &problems.to_string())
}

/// The dialog and the run of the doctor it shows.
struct Report {
    front: Front,
    details: Details,
    client: Weak<Client>,
    /// The state the window shows, which Recarregar keeps on or off.
    shown: Weak<RefCell<State>>,
    /// The doctor running and the task that waits for it.
    running: RefCell<Option<(glib::JoinHandle<()>, gio::Subprocess)>>,
    paths: Rc<paths::Paths>,
    rules: Rc<rules::RulesInForce>,
}

impl Report {
    /// Run the doctor, and show what it gives, redacted for this session.
    fn run(self: &Rc<Self>) {
        self.stop();
        self.rules.fill();
        self.details.pages.set_visible_child_name("checking");
        self.details.again.set_sensitive(false);
        self.front.copy.set_sensitive(false);
        match start_doctor() {
            Ok(doctor) => {
                let weak = Rc::downgrade(self);
                let task = glib::spawn_future_local({
                    let doctor = doctor.clone();
                    async move {
                        let identity = gio::spawn_blocking(Identity::of_this_session);
                        let outcome = doctor_outcome(doctor).await;
                        let identity = identity.await;
                        let Some(report) = weak.upgrade() else {
                            return;
                        };
                        report.running.replace(None);
                        match identity {
                            Ok(identity) => report.show(outcome, &identity),
                            // Without it nothing can be redacted: no text.
                            Err(_) => report.show(
                                Outcome::Failed {
                                    cause: tr("this session could not be read"),
                                    text: String::new(),
                                },
                                &Identity::default(),
                            ),
                        }
                    }
                });
                self.running.replace(Some((task, doctor)));
            }
            Err(cause) => self.show(
                Outcome::Failed {
                    cause,
                    text: String::new(),
                },
                &Identity::default(),
            ),
        }
    }

    /// Stop a doctor still running: its result never reaches the dialog.
    fn stop(&self) {
        if let Some((task, doctor)) = self.running.take() {
            task.abort();
            doctor.force_exit();
        }
    }

    /// Show what the doctor gave, its text without what `identity` names,
    /// and say it to a screen reader when the details are in view.
    fn show(self: &Rc<Self>, outcome: Outcome, identity: &Identity) {
        let details = &self.details;
        while let Some(row) = details.points.first_child() {
            details.points.remove(&row);
        }
        let (summary, text, failed) = match outcome {
            Outcome::Report(doctor) => {
                for check in doctor.points() {
                    details.points.append(&self.point_row(check));
                }
                let facts = microphone_facts(&doctor);
                details.microphone.set_visible(facts.is_some());
                for (row, fact) in details.facts.iter().zip(facts.unwrap_or_default()) {
                    row.set_subtitle(&fact);
                }
                (summary(doctor.problems), doctor.text(), false)
            }
            Outcome::Failed { cause, text } => {
                details.microphone.set_visible(false);
                (
                    tr("The diagnostic did not run: {cause}").replace("{cause}", &cause),
                    text,
                    true,
                )
            }
        };
        let text = redact(&text, identity, &crate::assistant::markers());
        details
            .points
            .set_visible(details.points.first_child().is_some());
        crate::processing::set_class(&details.summary, "error", failed);
        details.summary.set_text(&summary);
        details.text.buffer().set_text(&text);
        details.text.set_visible(!text.is_empty());
        self.front.copy.set_sensitive(!text.is_empty());
        self.front.copy_word.set_text(&tr("Copy"));
        self.front
            .copy
            .update_property(&[gtk::accessible::Property::Label(&tr("Copy the report"))]);
        details.again.set_sensitive(true);
        details.pages.set_visible_child_name("report");
        if self.front.root.visible_page().as_ref() == Some(&details.page) {
            details.again.grab_focus();
            crate::announce(&details.again, &summary);
        }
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

    /// Copy exactly what the technical details show.
    fn copy(&self) {
        let buffer = self.details.text.buffer();
        let shown = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        self.front.copy.clipboard().set_text(&shown);
        self.front.copy_word.set_text(&tr("Copied"));
        self.front
            .copy
            .update_property(&[gtk::accessible::Property::Label(&tr("Copied"))]);
        crate::announce(&self.front.copy, &tr("Copied"));
    }

    /// The rows of the first page and what each opens.
    fn connect(self: &Rc<Self>, audio: &Weak<Audio>) {
        let front = &self.front;
        let paths = leading_row(
            &tr("Where the sound goes"),
            &tr("Each path, from the program to the speaker or the headphones"),
        );
        front.offer(&paths, &self.paths.page);
        front.offer(&self.rules.row, &self.rules.page);
        let details = leading_row(
            &tr("Technical details"),
            &tr("Versions, modules and original messages"),
        );
        front.offer(&details, &self.details.page);
        let audio = audio.clone();
        front
            .assistant
            .connect_activated(move |row| crate::assistant::open(row, &audio, None));
        // Back on the first page, where a rule may have changed since.
        let rules = Rc::downgrade(&self.rules);
        front.root.connect_popped(move |_, _| {
            if let Some(rules) = rules.upgrade() {
                rules.fill();
            }
        });
        let weak = Rc::downgrade(self);
        front.copy.connect_clicked(move |_| {
            if let Some(report) = weak.upgrade() {
                report.copy();
            }
        });
        let weak = Rc::downgrade(self);
        self.details.again.connect_clicked(move |_| {
            if let Some(report) = weak.upgrade() {
                report.run();
            }
        });
    }
}

/// Open "Support report" over `parent` and run the doctor for
/// it; its fixes go through `client`, with the state the window `shown`,
/// and its graph pages draw `audio`'s reading. Closing the dialog stops a
/// doctor still running.
pub fn open_report(
    parent: &impl IsA<gtk::Widget>,
    (client, shown): (&Weak<Client>, &Rc<RefCell<State>>),
    audio: &Weak<Audio>,
) {
    let report = Rc::new(Report {
        front: Front::new(),
        details: Details::new(),
        client: client.clone(),
        shown: Rc::downgrade(shown),
        running: RefCell::default(),
        paths: paths::Paths::new(audio),
        rules: rules::RulesInForce::new(client, audio),
    });
    report.connect(audio);
    let dialog = Dialog::builder(Some(parent))
        .title(tr("Support report"))
        .content_width(520)
        .content_height(430)
        .child(&report.front.root)
        .build();
    report.run();
    dialog.connect_closed(move |_| report.stop());
    dialog.present();
}
