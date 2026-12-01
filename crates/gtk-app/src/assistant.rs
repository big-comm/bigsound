//! "Copy for an AI assistant": the text a person pastes into an AI
//! site to ask for help, shown whole before it is copied. Nothing is sent:
//! the clipboard is the only way out.
//!
//! The words are put together here, from the doctor, the window's reading
//! of the graph and what `bigsound_core::assistant::gather` reads; the
//! redaction and the size limit are `bigsound_core::assistant::compose`'s.
//! The doctor and the reading run only while the dialog is open.

use crate::audio::Audio;
use crate::naming::{Naming, card_naming, naming};
use crate::report::doctor::{Outcome, doctor_outcome, point, start_doctor};
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use bigsound_audio::{Graph, Node};
use bigsound_core::assistant::{Draft, Gathered, Section, compose, gather};
use bigsound_core::redact::Markers;
use gettextrs::ngettext;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// How long the doctor may take before the text goes without it.
const DOCTOR_PATIENCE: Duration = Duration::from_secs(20);

/// What a removal leaves in its place, in the person's language.
pub(crate) fn markers() -> Markers {
    Markers {
        ip: tr("[IP removed]"),
        mac: tr("[MAC removed]"),
        host: tr("[computer]"),
        user: tr("[user]"),
        serial: tr("[serial number removed]"),
    }
}

/// A device as the pages name it, with the name the sound service uses.
fn device_words(graph: &Graph, node: &Node) -> String {
    let Naming { name, detail, .. } = naming(graph, node);
    if detail.is_empty() {
        format!("{name} [{}]", node.name)
    } else {
        format!("{name} ({detail}) [{}]", node.name)
    }
}

/// The devices of `graph`: the output and the input in use, each card with
/// its mode, and the rate and block size the server runs at.
fn devices(graph: Option<&Graph>) -> Section {
    let Some(graph) = graph else {
        return Section {
            title: tr("Devices: the sound service did not answer"),
            lines: Vec::new(),
        };
    };
    let in_use = |words: String, node: Option<&Node>| {
        let device = node.map_or_else(|| tr("none"), |node| device_words(graph, node));
        words.replace("{device}", &device)
    };
    let mut lines = vec![
        in_use(tr("Default output: {device}"), graph.default_sink()),
        in_use(tr("Default input: {device}"), graph.default_source()),
    ];
    for card in graph.cards() {
        let Naming { name, detail, .. } = card_naming(graph, card);
        let mode = graph.active_profile(card.id).and_then(|active| {
            let mut profiles = graph.profiles_of(card.id);
            profiles.find(|profile| profile.index == active)
        });
        let product = if detail.is_empty() {
            name
        } else {
            format!("{name} ({detail})")
        };
        lines.push(match mode {
            Some(mode) => tr("{card}, mode \"{mode}\"")
                .replace("{card}", &product)
                .replace("{mode}", &mode.description),
            None => product,
        });
    }
    let clock = |key: &str| graph.metadata("settings")?.get(key).cloned();
    if let (Some(rate), Some(quantum)) = (clock("clock.rate"), clock("clock.quantum")) {
        lines.push(
            tr("Rate {rate} Hz, quantum {quantum}")
                .replace("{rate}", &rate)
                .replace("{quantum}", &quantum),
        );
    }
    Section {
        title: tr("Devices"),
        lines,
    }
}

/// The system's versions and the diagnostic's points with a problem, as
/// the doctor read them.
fn diagnosed(outcome: &Outcome) -> Vec<Section> {
    let doctor = match outcome {
        Outcome::Report(doctor) => doctor,
        Outcome::Failed { cause, .. } => {
            return vec![Section {
                title: tr("The diagnostic did not run: {cause}").replace("{cause}", cause),
                lines: vec![format!("BigSound {}", env!("CARGO_PKG_VERSION"))],
            }];
        }
    };
    let known = |field: &Option<String>| field.clone().unwrap_or_else(|| tr("unknown"));
    let system = Section {
        title: tr("System"),
        lines: vec![
            tr("{system}, kernel {kernel}")
                .replace("{system}", &known(&doctor.system))
                .replace("{kernel}", &known(&doctor.kernel)),
            format!(
                "PipeWire {}, WirePlumber {}, BigSound {}",
                known(&doctor.pipewire),
                known(&doctor.wireplumber),
                known(&doctor.bigsound)
            ),
        ],
    };
    let mut points = Vec::new();
    for check in doctor.points() {
        let (sentence, _) = point(check);
        points.push(if sentence == check.text {
            sentence
        } else {
            format!("{sentence} ({})", check.text)
        });
    }
    let title = if points.is_empty() {
        tr("Points with a problem: none")
    } else {
        tr("Points with a problem")
    };
    let points = Section {
        title,
        lines: points,
    };
    vec![system, points]
}

/// What `gathered` read of the units and the plugin faults, and the
/// journal's lines; what could not be read says why.
fn read_here(gathered: &Gathered) -> (Vec<Section>, Vec<String>) {
    let titled = |title: String| Section {
        title,
        lines: Vec::new(),
    };
    let units = match &gathered.units {
        Ok(lines) if !lines.is_empty() => Section {
            title: tr("Units"),
            lines: lines.clone(),
        },
        Ok(_) => titled(tr("Units: systemd did not say")),
        Err(error) => {
            titled(tr("Units: could not be read ({cause})").replace("{cause}", &error.to_string()))
        }
    };
    let faults = if gathered.faults.is_empty() {
        titled(tr("BigSound plugin faults: none"))
    } else {
        Section {
            title: tr("BigSound plugin faults"),
            lines: gathered.faults.clone(),
        }
    };
    let mut sections = vec![units, faults];
    let journal = match &gathered.journal {
        Ok(lines) if !lines.is_empty() => lines.clone(),
        Ok(_) => {
            sections.push(titled(tr("This session's journal: no warning or error")));
            Vec::new()
        }
        Err(error) => {
            sections.push(titled(
                tr("This session's journal: could not be read ({cause})")
                    .replace("{cause}", &error.to_string()),
            ));
            Vec::new()
        }
    };
    (sections, journal)
}

/// What the text is made of: the request, the `symptom` the person chose,
/// how many times WirePlumber left the graph in the last minute
/// (`departures`), then what the doctor, the graph and this machine say.
fn draft(
    (symptom, departures): (Option<&str>, usize),
    outcome: &Outcome,
    graph: Option<&Graph>,
    gathered: &Gathered,
) -> Draft {
    let mut opening = vec![tr(
        "Analyze this and suggest solutions step by step. I am not technical: say what to click or type at each step.",
    )];
    if let Some(symptom) = symptom {
        opening.push(tr("What I notice: {symptom}.").replace("{symptom}", symptom));
    }
    if departures > 0 {
        opening.push(
            ngettext(
                "BigSound saw WirePlumber go down {count} time in the last minute.",
                "BigSound saw WirePlumber go down {count} times in the last minute.",
                u32::try_from(departures).unwrap_or(u32::MAX),
            )
            .replace("{count}", &departures.to_string()),
        );
    }
    let mut sections = diagnosed(outcome);
    sections.push(devices(graph));
    let (read, journal) = read_here(gathered);
    sections.extend(read);
    Draft {
        opening,
        sections,
        journal,
    }
}

/// The title of the journal's `kept` lines.
fn journal_title(kept: usize) -> String {
    ngettext(
        "This session's journal, warnings and errors (last {count} line)",
        "This session's journal, warnings and errors (last {count} lines)",
        u32::try_from(kept).unwrap_or(u32::MAX),
    )
    .replace("{count}", &kept.to_string())
}

/// The text, read only: it takes the focus, so the keyboard selects in it
/// and a screen reader reads it.
fn text_view() -> gtk::TextView {
    let text = gtk::TextView::builder()
        .editable(false)
        .accepts_tab(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(12)
        .right_margin(12)
        .build();
    text.update_property(&[gtk::accessible::Property::Label(&tr(
        "Text for the AI assistant",
    ))]);
    text
}

/// The text shown while it is put together, then the text itself.
fn text_pages(text: &gtk::TextView) -> gtk::Stack {
    let preparing = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .valign(gtk::Align::Center)
        .build();
    preparing.append(
        &adw::Spinner::builder()
            .width_request(32)
            .height_request(32)
            .build(),
    );
    preparing.append(&gtk::Label::new(Some(&tr("Preparing the text…"))));
    let pages = gtk::Stack::builder().vexpand(true).build();
    pages.add_named(&preparing, Some("preparing"));
    pages.add_named(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(text)
            .css_classes(["assistant-text"])
            .build(),
        Some("text"),
    );
    pages
}

/// A dimmed sentence of the dialog, wrapped.
fn sentence(words: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(words)
        .wrap(true)
        .xalign(0.0)
        .css_classes(classes)
        .build()
}

/// The dialog, and the doctor and the reading it waits for.
struct Assistant {
    pages: gtk::Stack,
    text: gtk::TextView,
    count: gtk::Label,
    copy: gtk::Button,
    copy_content: adw::ButtonContent,
    content: adw::ToolbarView,
    /// The task that puts the text together and the doctor it runs.
    running: RefCell<Option<(glib::JoinHandle<()>, Option<gio::Subprocess>)>>,
}

impl Assistant {
    fn new() -> Rc<Self> {
        let text = text_view();
        let pages = text_pages(&text);
        let count = sentence("", &["dimmed", "numeric"]);
        count.set_hexpand(true);
        let copy_content = adw::ButtonContent::builder()
            .icon_name("edit-copy-symbolic")
            .label(tr("Copy"))
            .build();
        let copy = gtk::Button::builder()
            .child(&copy_content)
            .sensitive(false)
            .css_classes(["suggested-action"])
            .build();
        let footer = gtk::Box::builder().spacing(10).build();
        footer.append(&count);
        footer.append(&copy);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_bottom(14)
            .margin_start(18)
            .margin_end(18)
            .build();
        column.append(&sentence(
            &tr("Paste this text into an AI site to get suggestions. Check it first: this is exactly what will be copied."),
            &["dimmed"],
        ));
        column.append(&pages);
        column.append(&sentence(
            &tr("Removed: IP and MAC addresses, the computer's and the user's name, the home folder (it became ~), serial numbers."),
            &["dimmed", "caption"],
        ));
        column.append(&footer);
        let content = adw::ToolbarView::new();
        content.add_top_bar(&big_gtk_kit::window_handle::header_bar(
            adw::HeaderBar::builder(),
        ));
        content.set_content(Some(&column));
        Rc::new(Assistant {
            pages,
            text,
            count,
            copy,
            copy_content,
            content,
            running: RefCell::default(),
        })
    }

    /// Run the doctor and read this machine off the main loop, then show
    /// the text about `symptom` with `audio`'s reading of the graph.
    fn prepare(self: &Rc<Self>, audio: &Weak<Audio>, symptom: Option<String>) {
        let doctor = start_doctor();
        let running = doctor.as_ref().ok().cloned();
        let (weak, audio) = (Rc::downgrade(self), audio.clone());
        let task = glib::spawn_future_local(async move {
            let reading = gio::spawn_blocking(gather);
            let outcome = match doctor {
                Ok(doctor) => {
                    let waited = doctor_outcome(doctor.clone());
                    match glib::future_with_timeout(DOCTOR_PATIENCE, waited).await {
                        Ok(outcome) => outcome,
                        Err(_) => {
                            doctor.force_exit();
                            Outcome::Failed {
                                cause: tr("it did not answer in time"),
                                text: String::new(),
                            }
                        }
                    }
                }
                Err(cause) => Outcome::Failed {
                    cause,
                    text: String::new(),
                },
            };
            let gathered = reading.await;
            let Some(assistant) = weak.upgrade() else {
                return;
            };
            assistant.running.replace(None);
            let Ok(gathered) = gathered else {
                assistant.show(&tr("The text could not be prepared."), false);
                return;
            };
            let audio = audio.upgrade();
            let departures = audio
                .as_ref()
                .map_or(0, |audio| audio.departures().recent(Instant::now()));
            let graph = audio.as_ref().map(|audio| audio.graph());
            let graph = graph.as_ref().and_then(|graph| graph.as_ref());
            let draft = draft((symptom.as_deref(), departures), &outcome, graph, &gathered);
            let text = compose(&draft, &journal_title, &gathered.identity, &markers());
            assistant.show(&text, true);
        });
        self.running.replace(Some((task, running)));
    }

    /// Show `text`; `ready` when it is the text to copy, with its size.
    fn show(&self, text: &str, ready: bool) {
        self.text.buffer().set_text(text);
        self.pages.set_visible_child_name("text");
        self.copy.set_sensitive(ready);
        if !ready {
            return;
        }
        let count = text.chars().count();
        let size = ngettext(
            "{count} character · fits in a conversation",
            "{count} characters · fits in a conversation",
            u32::try_from(count).unwrap_or(u32::MAX),
        )
        .replace("{count}", &crate::controls::grouped(count));
        self.count.set_text(&size);
        self.copy.grab_focus();
        crate::announce(&self.copy, &size);
    }

    /// Copy exactly what the text view shows.
    fn copy(&self) {
        let buffer = self.text.buffer();
        let shown = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        self.copy.clipboard().set_text(&shown);
        self.copy_content.set_icon_name("object-select-symbolic");
        self.copy_content.set_label(&tr("Copied"));
        crate::announce(&self.copy, &tr("Copied"));
    }

    /// Stop the doctor and the task still waiting for it.
    fn stop(&self) {
        if let Some((task, doctor)) = self.running.take() {
            task.abort();
            if let Some(doctor) = doctor {
                doctor.force_exit();
            }
        }
    }
}

/// Open "Copy for an AI assistant" over `parent`: the text about the
/// sound of this computer, with the `symptom` the person chose when there
/// is one, read from `audio`'s graph, the doctor and this session's
/// journal. Closing it stops what it still runs and gives the focus back.
pub fn open(parent: &impl IsA<gtk::Widget>, audio: &Weak<Audio>, symptom: Option<&str>) {
    let assistant = Assistant::new();
    let dialog = Dialog::builder(Some(parent))
        .title(tr("Copy for an AI assistant"))
        .content_width(560)
        .content_height(580)
        .child(&assistant.content)
        .build();
    let weak = Rc::downgrade(&assistant);
    assistant.copy.connect_clicked(move |_| {
        if let Some(assistant) = weak.upgrade() {
            assistant.copy();
        }
    });
    assistant.prepare(audio, symptom.map(str::to_owned));
    dialog.connect_closed(move |_| assistant.stop());
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_audio::NodeKind;
    use bigsound_core::redact::Identity;
    use bigsound_core::tool::ToolError;

    fn gathered(lines: &[&str]) -> Gathered {
        let lines = || Ok(lines.iter().map(|line| (*line).to_owned()).collect());
        Gathered {
            identity: Identity::default(),
            units: lines(),
            journal: lines(),
            faults: Vec::new(),
        }
    }

    /// The titles of the sections of `draft`.
    fn titles(draft: &Draft) -> Vec<&str> {
        let titles = draft.sections.iter().map(|section| section.title.as_str());
        titles.collect()
    }

    /// With nothing readable, each part says so and nothing is invented.
    #[test]
    fn missing_parts_said() {
        let failed = Outcome::Failed {
            cause: "it ended with status 2".into(),
            text: String::new(),
        };
        let unread = Gathered {
            units: Err(ToolError::Bound("no answer within 5 s".into())),
            journal: Err(ToolError::Exit {
                status: Some(1),
                said: "no journal".into(),
            }),
            ..gathered(&[])
        };
        let draft = draft((None, 0), &failed, None, &unread);
        assert_eq!(draft.opening.len(), 1);
        assert_eq!(
            titles(&draft),
            [
                "The diagnostic did not run: it ended with status 2",
                "Devices: the sound service did not answer",
                "Units: could not be read (no answer within 5 s)",
                "BigSound plugin faults: none",
                "This session's journal: could not be read (no journal)",
            ]
        );
        assert!(draft.journal.is_empty());
        let quiet = super::draft((None, 0), &failed, None, &gathered(&[]));
        assert_eq!(
            titles(&quiet)[2..],
            [
                "Units: systemd did not say",
                "BigSound plugin faults: none",
                "This session's journal: no warning or error",
            ]
        );
    }

    /// The symptom, the devices in use by the server's own names, and the
    /// units and journal as read.
    #[test]
    fn readings_laid_out() {
        let mut graph = Graph::default();
        for (id, kind, name) in [
            (50, NodeKind::Sink, "alsa_output.speakers"),
            (51, NodeKind::Source, "alsa_input.microphone"),
        ] {
            graph.upsert_node(Node {
                id,
                kind,
                name: name.into(),
                label: name.into(),
                described: true,
                ..Node::default()
            });
        }
        graph.set_default_sink(Some("alsa_output.speakers".into()));
        let failed = Outcome::Failed {
            cause: "x".into(),
            text: String::new(),
        };
        let read = Gathered {
            faults: vec!["big_loud".into()],
            ..gathered(&["pipewire: active (running)"])
        };
        let draft = draft((Some("No sound"), 4), &failed, Some(&graph), &read);
        assert_eq!(draft.opening[1], "What I notice: No sound.");
        assert_eq!(
            draft.opening[2],
            "BigSound saw WirePlumber go down 4 times in the last minute."
        );
        let devices = &draft.sections[1];
        assert_eq!(devices.title, "Devices");
        assert_eq!(
            devices.lines,
            [
                "Default output: alsa_output.speakers [alsa_output.speakers]",
                "Default input: none",
            ]
        );
        assert_eq!(draft.sections[2].lines, ["pipewire: active (running)"]);
        assert_eq!(draft.sections[3].lines, ["big_loud"]);
        assert_eq!(draft.journal, ["pipewire: active (running)"]);
        assert_eq!(
            journal_title(3),
            "This session's journal, warnings and errors (last 3 lines)"
        );
    }
}
