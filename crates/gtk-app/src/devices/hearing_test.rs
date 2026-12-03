//! "Adjust to my hearing", in the ⌄ of the output in use on Sound outputs: with
//! headphones, a tone at each of six frequencies in one ear, then the
//! other, which the person raises from quiet until they just hear it.
//! BigSound then evens out what each ear hears (see
//! [`bigsound_core::correction::Hearing`]). While the test runs, the output
//! plays through a neutral chain, so each tone reaches one ear as it was
//! played; a change of its volume, of the output in use or of its socket
//! stops the test: the levels found would not compare.

use crate::audio::Audio;
use crate::client::{Client, Command, Correction};
use crate::home::centered;
use crate::tr;
use big_gtk_kit::dialog::Dialog;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, Volume, channel_abbreviation};
use bigsound_core::correction::{HEARING_HZ, Hearing, THRESHOLD_DB};
use bigsound_core::state::State;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// How much Quieter and Louder move the tone, in dB.
const STEP_DB: f64 = 2.0;

/// How far below the threshold just found the next tone starts, in dB.
const START_BELOW_DB: f64 = 10.0;

/// The output as the test found it: a change of any of it stops the test.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    node: GlobalId,
    /// The positions of its left and right channels.
    ears: Option<[u32; 2]>,
    volume: Option<Volume>,
    route: Option<i32>,
}

impl Seen {
    fn of(graph: &Graph, node: &Node) -> Self {
        let volume = graph.volume_of(node.id).cloned();
        let position = |name: &str| {
            volume.as_ref().and_then(|volume| {
                volume
                    .positions
                    .iter()
                    .copied()
                    .find(|&position| channel_abbreviation(position) == Some(name))
            })
        };
        Seen {
            node: node.id,
            ears: position("FL")
                .zip(position("FR"))
                .map(|(left, right)| [left, right]),
            volume,
            route: graph.route_of(node.id).map(|route| route.index),
        }
    }
}

/// What the row says of `hearing`.
fn summary(hearing: &Hearing) -> String {
    let [left, right] = hearing
        .boosts()
        .map(|boosts| boosts.iter().copied().fold(0.0_f64, f64::max));
    tr("Adjusted to your hearing · up to {left} on the left, {right} on the right")
        .replace(
            "{left}",
            &crate::controls::text(left, crate::controls::Unit::Db),
        )
        .replace(
            "{right}",
            &crate::controls::text(right, crate::controls::Unit::Db),
        )
}

/// What to do before the first tone, and the button that plays it.
fn intro_page() -> (gtk::Box, gtk::Button) {
    let intro = centered("", &[]);
    intro.set_label(&tr("Put on the headphones and pause other sound. Keep the volume, the output and its socket as they are: changing them stops the test. Each tone starts quiet; raise it until you just hear it."));
    let begin = gtk::Button::builder()
        .label(tr("Start the test"))
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .build();
    page.append(&intro);
    page.append(&begin);
    (page, begin)
}

/// The page of the tones and its parts.
struct TonePage {
    page: gtk::Box,
    heading: gtk::Label,
    progress: gtk::Label,
    level: gtk::Label,
    loudest: gtk::Label,
    quieter: gtk::Button,
    louder: gtk::Button,
    again: gtk::Button,
    heard: gtk::Button,
}

fn tone_page() -> TonePage {
    let loudest = centered("", &["caption"]);
    loudest.set_label(&tr(
        "This is the loudest the test plays. If you do not hear it, cancel the test.",
    ));
    let button = |text: String| {
        gtk::Button::builder()
            .label(text)
            .halign(gtk::Align::Center)
            .build()
    };
    let tones = TonePage {
        page: gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build(),
        heading: centered("", &["title-2"]),
        progress: centered("", &["dim-label"]),
        level: centered("", &["title-3", "numeric"]),
        loudest,
        quieter: button(tr("Quieter")),
        louder: button(tr("Louder")),
        again: button(tr("Play again")),
        heard: gtk::Button::builder()
            .label(tr("I hear it"))
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build(),
    };
    let levels = gtk::Box::builder()
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    levels.append(&tones.quieter);
    levels.append(&tones.level);
    levels.append(&tones.louder);
    for widget in [
        tones.heading.upcast_ref::<gtk::Widget>(),
        tones.progress.upcast_ref(),
        levels.upcast_ref(),
        tones.loudest.upcast_ref(),
        tones.again.upcast_ref(),
        tones.heard.upcast_ref(),
    ] {
        tones.page.append(widget);
    }
    tones
}

/// The dialog's content: its header over `pages` and the line that says
/// what the test is not.
fn framed(pages: &gtk::Stack) -> adw::ToolbarView {
    let note = centered("", &["caption", "dim-label"]);
    note.set_label(&tr("This is not a medical exam: it evens out what each ear hears through these headphones, and does not measure your hearing."));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    content.append(pages);
    content.append(&note);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&big_gtk_kit::window_handle::header_bar(
        adw::HeaderBar::builder(),
    ));
    view.set_content(Some(&content));
    view
}

/// One run of the test, from its dialog's opening to its closing.
struct Run {
    dialog: Dialog,
    stack: gtk::Stack,
    heading: gtk::Label,
    progress: gtk::Label,
    level: gtk::Label,
    loudest: gtk::Label,
    quieter: gtk::Button,
    louder: gtk::Button,
    heard: gtk::Button,
    seen: Seen,
    /// The tone playing: its ear (0 left) and frequency, as one index.
    step: Cell<usize>,
    level_db: Cell<f64>,
    thresholds: RefCell<[[f64; 6]; 2]>,
    /// The test ended: applied, cancelled or stopped.
    over: Cell<bool>,
}

pub(super) struct HearingTest {
    pub(super) row: adw::ActionRow,
    start: gtk::Button,
    remove: gtk::Button,
    client: Weak<Client>,
    audio: Weak<Audio>,
    /// The output in use as the last graph showed it.
    seen: RefCell<Option<Seen>>,
    run: RefCell<Option<Rc<Run>>>,
}

impl HearingTest {
    pub(super) fn new(client: &Weak<Client>, audio: &Weak<Audio>) -> Rc<Self> {
        let row = adw::ActionRow::builder()
            .title(tr("Adjust to my hearing"))
            .use_markup(false)
            .build();
        row.set_subtitle_lines(3);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text(tr("Remove the hearing adjustment"))
            .css_classes(["flat"])
            .build();
        let start = gtk::Button::builder()
            .label(tr("Start…"))
            .valign(gtk::Align::Center)
            .build();
        row.add_suffix(&start);
        row.add_suffix(&remove);
        let test = Rc::new(HearingTest {
            row,
            start,
            remove,
            client: client.clone(),
            audio: audio.clone(),
            seen: RefCell::default(),
            run: RefCell::default(),
        });
        let weak = Rc::downgrade(&test);
        test.start.connect_clicked(move |_| {
            if let Some(test) = weak.upgrade() {
                test.begin();
            }
        });
        let weak = Rc::downgrade(&test);
        test.remove.connect_clicked(move |_| {
            if let Some(test) = weak.upgrade() {
                test.start.grab_focus();
                let command = Command::Correct(None, Correction::Hearing(None));
                crate::client::send(&test.client, &test.row, command);
            }
        });
        test
    }

    /// Show the output `node`, named `device`; the row only while it is in
    /// use. A test running stops when the output changes.
    pub(super) fn show(
        &self,
        graph: &Graph,
        node: &Node,
        in_use: bool,
        device: &str,
        state: &State,
    ) {
        self.row.set_visible(in_use);
        let seen = in_use.then(|| Seen::of(graph, node));
        let running = self.run.borrow().clone();
        if let Some(run) = running
            && seen.as_ref() != Some(&run.seen)
        {
            self.stop(&run, &tr("The volume, the output or its socket changed, so the levels found no longer compare. Start again with them as they are."));
        }
        let stereo = seen.as_ref().is_some_and(|seen| seen.ears.is_some());
        self.seen.replace(seen);
        let original = state.profile == crate::targets::ORIGINAL;
        self.row.set_subtitle(&match (&state.hearing, original, stereo) {
            (_, true, _) => tr("Original sound plays no correction; choose another optimization to use one"),
            (_, false, false) => tr("The test needs an output with a left and a right channel"),
            (Some(hearing), false, true) => summary(hearing),
            (None, false, true) => tr("With headphones, find the quietest tone each ear hears; BigSound evens out the rest"),
        });
        self.start.set_sensitive(!original && stereo);
        self.start.set_label(&if state.hearing.is_some() {
            tr("Test again…")
        } else {
            tr("Start…")
        });
        // A button names itself by its label, a relation that outranks
        // the name given here.
        self.start
            .reset_relation(gtk::AccessibleRelation::LabelledBy);
        self.start
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Test my hearing with {device}").replace("{device}", device),
            )]);
        self.remove.set_visible(state.hearing.is_some());
        // Under Original sound it rests with Start, which its click focuses.
        self.remove.set_sensitive(!original);
        self.remove
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Remove the hearing adjustment of {device}").replace("{device}", device),
            )]);
    }

    /// Open the test on the output in use.
    fn begin(self: &Rc<Self>) {
        let Some(seen) = self.seen.borrow().clone() else {
            return;
        };
        if seen.ears.is_none() {
            return;
        }
        let run = Rc::new(self.dialog(seen));
        self.run.replace(Some(run.clone()));
        run.dialog.present();
    }

    fn dialog(self: &Rc<Self>, seen: Seen) -> Run {
        let (intro, begin) = intro_page();
        let tones = tone_page();
        let stack = gtk::Stack::new();
        stack.add_named(&intro, Some("intro"));
        stack.add_named(&tones.page, Some("tones"));
        let dialog = Dialog::builder(Some(&self.row))
            .title(tr("Adjust to my hearing"))
            .content_width(460)
            .child(&framed(&stack))
            .build();
        let run = Run {
            dialog,
            stack,
            heading: tones.heading,
            progress: tones.progress,
            level: tones.level,
            loudest: tones.loudest,
            quieter: tones.quieter,
            louder: tones.louder,
            heard: tones.heard,
            seen,
            step: Cell::new(0),
            level_db: Cell::new(THRESHOLD_DB.min),
            thresholds: RefCell::new([[THRESHOLD_DB.min; 6]; 2]),
            over: Cell::new(false),
        };
        self.connect_run(&run, &begin, &tones.again);
        run
    }

    fn connect_run(self: &Rc<Self>, run: &Run, begin: &gtk::Button, again: &gtk::Button) {
        let weak = Rc::downgrade(self);
        let act = move |action: fn(&Rc<HearingTest>, &Rc<Run>)| {
            let weak = weak.clone();
            move |_: &gtk::Button| {
                let Some(test) = weak.upgrade() else {
                    return;
                };
                let running = test.run.borrow().clone();
                if let Some(run) = running {
                    action(&test, &run);
                }
            }
        };
        begin.connect_clicked(act(|test, run| {
            // From here the output plays through the neutral chain.
            if let Some(client) = test.client.upgrade()
                && let Err(error) = client.hearing_test_chain(true)
            {
                let detail = crate::cause(&crate::client::Failure::from(error));
                return test.stop(run, &detail);
            }
            run.stack.set_visible_child_name("tones");
            test.tone(run);
            run.heard.grab_focus();
        }));
        run.quieter
            .connect_clicked(act(|test, run| test.move_level(run, -STEP_DB)));
        run.louder
            .connect_clicked(act(|test, run| test.move_level(run, STEP_DB)));
        again.connect_clicked(act(|test, run| test.play(run)));
        run.heard.connect_clicked(act(|test, run| test.heard(run)));
        let weak = Rc::downgrade(self);
        run.dialog.connect_closed(move |_| {
            if let Some(test) = weak.upgrade() {
                test.close_run();
            }
        });
    }

    /// The tone of the run's step, starting quiet.
    fn tone(&self, run: &Run) {
        let step = run.step.get();
        let (ear, band) = (step / HEARING_HZ.len(), step % HEARING_HZ.len());
        let heading = if ear == 0 {
            tr("Left ear · {frequency}")
        } else {
            tr("Right ear · {frequency}")
        };
        run.heading.set_label(&heading.replace(
            "{frequency}",
            &crate::controls::text(HEARING_HZ[band], crate::controls::Unit::Hz),
        ));
        run.progress.set_label(
            &tr("Tone {number} of {count}")
                .replace("{number}", &(step + 1).to_string())
                .replace("{count}", &(2 * HEARING_HZ.len()).to_string()),
        );
        let start = if band == 0 {
            THRESHOLD_DB.min
        } else {
            (run.thresholds.borrow()[ear][band - 1] - START_BELOW_DB).max(THRESHOLD_DB.min)
        };
        run.level_db.set(start);
        self.play(run);
    }

    fn move_level(&self, run: &Run, by: f64) {
        let level = (run.level_db.get() + by).clamp(THRESHOLD_DB.min, THRESHOLD_DB.max);
        run.level_db.set(level);
        self.play(run);
    }

    /// Play the tone at its level, and show the level.
    fn play(&self, run: &Run) {
        let level = run.level_db.get();
        let shown = crate::controls::text(level, crate::controls::Unit::Db);
        run.level.set_label(&shown);
        run.level
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Tone level: {level}").replace("{level}", &shown),
            )]);
        run.quieter.set_sensitive(level > THRESHOLD_DB.min);
        run.louder.set_sensitive(level < THRESHOLD_DB.max);
        run.loudest.set_visible(level >= THRESHOLD_DB.max);
        let Some(ears) = run.seen.ears else {
            return;
        };
        let step = run.step.get();
        if let Some(audio) = self.audio.upgrade() {
            audio.send(AudioCommand::HearingTone {
                device: run.seen.node,
                position: ears[step / HEARING_HZ.len()],
                pitch_hz: HEARING_HZ[step % HEARING_HZ.len()] as f32,
                level_db: level as f32,
            });
        }
    }

    /// The person hears the tone: keep its level, and go to the next tone,
    /// or apply what the test found.
    fn heard(self: &Rc<Self>, run: &Run) {
        let step = run.step.get();
        run.thresholds.borrow_mut()[step / HEARING_HZ.len()][step % HEARING_HZ.len()] =
            run.level_db.get();
        if step + 1 < 2 * HEARING_HZ.len() {
            run.step.set(step + 1);
            self.tone(run);
            return;
        }
        let [left_db, right_db] = *run.thresholds.borrow();
        let hearing = Hearing { left_db, right_db };
        run.over.set(true);
        run.dialog.close();
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let test = Rc::downgrade(self);
        let tested = client.hearing_run();
        glib::spawn_future_local(async move {
            // The write publishes the output's entry from the files, the new
            // correction in it, which ends the neutral chain; a refused one
            // leaves it, so the files' entry plays again. The client's state
            // follows even when the output's row went meanwhile.
            let command =
                Command::Correct(client.hearing_tested(), Correction::Hearing(Some(hearing)));
            let done = client.call(vec![command]).await;
            let restored = match &done {
                Ok(()) => {
                    client.hearing_test_corrected(tested);
                    Ok(())
                }
                Err(_) if client.hearing_run() == tested => client.hearing_test_chain(false),
                Err(_) => Ok(()),
            };
            // Said over Start, or over the window once the output's row is
            // gone.
            let test = test.upgrade();
            let place: gtk::Widget = match &test {
                Some(test) => test.start.clone().upcast(),
                None => client.ui().window.clone().upcast(),
            };
            match done {
                Ok(()) => crate::announce(&place, &tr("Adjusted to your hearing")),
                Err(error) => {
                    if let Err(refused) = restored {
                        put_back_refused(&place, refused);
                    }
                    crate::show_error(
                        &place,
                        &tr("Could not apply the change"),
                        &crate::cause(&error),
                    );
                }
            }
        });
    }

    /// Stop the test, saying why.
    fn stop(&self, run: &Rc<Run>, why: &str) {
        if run.over.replace(true) {
            return;
        }
        self.restore();
        run.dialog.close();
        crate::show_error(&self.start, &tr("The hearing test stopped"), why);
    }

    /// The dialog closed: a test that did not end plays the output as its
    /// files hold it again.
    fn close_run(&self) {
        let Some(run) = self.run.take() else {
            return;
        };
        if !run.over.replace(true) {
            self.restore();
        }
        self.start.grab_focus();
    }

    /// Play the output as its files hold it again; a failure is said over
    /// Start, as the output may keep the test's neutral chain.
    fn restore(&self) {
        if let Some(client) = self.client.upgrade()
            && let Err(error) = client.hearing_test_chain(false)
        {
            put_back_refused(&self.start, error);
        }
    }
}

/// Say over `widget` that the output tested could not be put back, for
/// `error`: it may keep the test's neutral chain.
fn put_back_refused(widget: &impl IsA<gtk::Widget>, error: bigsound_core::Error) {
    crate::show_error(
        widget,
        &tr("Could not put the output back after the hearing test"),
        &crate::cause(&error.into()),
    );
}
