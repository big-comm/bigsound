//! "The sound stutters or takes a moment to start": the measurement under that symptom.
//! "Measure 5 seconds" watches the graph's timings for five seconds, then
//! says in one sentence what was late and, where a rule for the output in
//! use may help, offers the two corrections to try. Closing the dialog
//! stops a watch still running.

use super::{Verdict, finding_row, rules};
use crate::audio::Audio;
use crate::client::Client;
use crate::tr;
use bigsound_audio::{Cause, Health, StopWatching};
use bigsound_core::device_rules::{self, Adjustment};
use gettextrs::ngettext;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Long enough for a stutter every few seconds to land inside it, short
/// enough that nobody walks away.
const WINDOW: Duration = Duration::from_secs(5);

/// `count` in the form `singular` or `plural` takes, with `{count}` filled.
fn counted(singular: &str, plural: &str, count: u32) -> String {
    ngettext(singular, plural, count).replace("{count}", &count.to_string())
}

/// A time in milliseconds to a tenth: blocks of sound differ by less than
/// one.
fn milliseconds(value: f64) -> String {
    crate::controls::with_unit(
        &crate::controls::decimal(value, 1),
        crate::controls::Unit::Ms,
    )
}

/// A share of the period, as the whole percentage a person reads.
fn percent(share: f64) -> String {
    crate::controls::text(share * 100.0, crate::controls::Unit::Percent)
}

/// A program that missed its deadline: an overrun only when its worst
/// finished block took longer than its period.
fn processing_words(
    name: &str,
    period_ms: f64,
    took_ms: f64,
    share: f64,
    xruns: u32,
) -> (Verdict, String, String) {
    let found = if took_ms > period_ms {
        tr("{name} is taking longer than the time available").replace("{name}", name)
    } else {
        counted(
            "{name} did not finish {count} block of sound in time",
            "{name} did not finish {count} blocks of sound in time",
            xruns,
        )
        .replace("{name}", name)
    };
    let meaning = counted(
        "Each block of sound has {period} to be ready, and at its worst this one used {share} of that. It missed {count} block during the test, and a block that arrives late arrives as a gap.",
        "Each block of sound has {period} to be ready, and at its worst this one used {share} of that. It missed {count} blocks during the test, and a block that arrives late arrives as a gap.",
        xruns,
    )
    .replace("{period}", &milliseconds(period_ms))
    .replace("{share}", &percent(share));
    (Verdict::Bad, found, meaning)
}

/// The finding in words: how it reads, what was found and what it means.
fn words_for(cause: &Cause) -> (Verdict, String, String) {
    match cause {
        Cause::Processing {
            name,
            period_ms,
            took_ms,
            share,
            xruns,
        } => processing_words(name, *period_ms, *took_ms, *share, *xruns),
        Cause::Bluetooth { name, xruns } => (
            Verdict::Bad,
            tr("The connection to {name} is unsteady").replace("{name}", name),
            counted(
                "Sound arrived late {count} time during the test. Bluetooth shares its band with Wi-Fi and microwave ovens, so distance and walls change this a lot.",
                "Sound arrived late {count} times during the test. Bluetooth shares its band with Wi-Fi and microwave ovens, so distance and walls change this a lot.",
                *xruns,
            ),
        ),
        Cause::Device { name, xruns } => (
            Verdict::Bad,
            tr("{name} is delivering some blocks late").replace("{name}", name),
            counted(
                "The device missed its moment {count} time during the test. Giving it a larger head start costs a little delay and usually stops the clicks.",
                "The device missed its moment {count} times during the test. Giving it a larger head start costs a little delay and usually stops the clicks.",
                *xruns,
            ),
        ),
        Cause::PowerSave { seconds } => (
            Verdict::Note,
            tr("Nothing was interrupted while we watched"),
            tr("But this computer's sound chip is allowed to power down after {seconds} seconds of quiet, and waking it up costs the start of the next sound. That fits clicks you hear when something begins, and not clicks in the middle.")
                .replace("{seconds}", &seconds.to_string()),
        ),
        Cause::Unattributed { xruns } => (
            Verdict::Bad,
            tr("The sound was interrupted, and nothing here says by what"),
            counted(
                "{count} interruption during the test, and no single program or device was behind it. That usually means the whole computer was busy: another program holding the processor, or a disk that stopped answering.",
                "{count} interruptions during the test, and no single program or device was behind them. That usually means the whole computer was busy: another program holding the processor, or a disk that stopped answering.",
                *xruns,
            ),
        ),
        Cause::Nothing => (
            Verdict::Good,
            tr("The sound played without a single interruption"),
            tr("Nothing was late during the test. If you hear it happen, run this again while it is happening: a few seconds of the problem is what this needs to see it."),
        ),
    }
}

/// What a watch ended on, in words, and the cause when it timed anything.
fn said(watched: &Result<Health, String>) -> ((Verdict, String, String), Option<Cause>) {
    match watched {
        Ok(health) if health.cycles == 0 => (
            (
                Verdict::Note,
                tr("Nothing played during the test"),
                tr("The sound service runs no cycles while nothing plays, so there was nothing to time. Play something and measure again."),
            ),
            None,
        ),
        Ok(health) => {
            let cause = bigsound_audio::cause_of(health, bigsound_audio::power_save());
            (words_for(&cause), Some(cause))
        }
        Err(cause) => (
            (
                Verdict::Bad,
                tr("This computer cannot report its sound timings"),
                tr("The sound service is not publishing them, so there is nothing to measure: {cause}.")
                    .replace("{cause}", cause),
            ),
            None,
        ),
    }
}

/// The corrections worth trying for `cause`: both rules for a device that
/// was late or sleeps when quiet, none for what a rule cannot change.
fn corrections(cause: &Cause) -> &'static [Adjustment] {
    match cause {
        Cause::Device { .. } | Cause::PowerSave { .. } => {
            &[Adjustment::KeepAwake, Adjustment::Headroom]
        }
        Cause::Processing { .. }
        | Cause::Bluetooth { .. }
        | Cause::Unattributed { .. }
        | Cause::Nothing => &[],
    }
}

/// The rows under the symptom, and the watch they run.
pub(super) struct Stutter {
    expander: adw::ExpanderRow,
    /// What to do, then what the watch found.
    finding: adw::ActionRow,
    /// The spinner or the verdict's icon before the finding.
    mark: RefCell<Option<gtk::Widget>>,
    measure: gtk::Button,
    /// The row that holds the button, named after it: GTK names no row
    /// after its content.
    measure_row: gtk::ListBoxRow,
    /// The corrections offered for the finding shown.
    offered: RefCell<Vec<adw::ActionRow>>,
    /// The watch running and the task waiting for it.
    running: RefCell<Option<(StopWatching, glib::JoinHandle<()>)>>,
    /// Restarts WirePlumber for a rule.
    client: Weak<Client>,
    /// The window's reading, for the output in use.
    audio: Weak<Audio>,
}

impl Stutter {
    /// The measurement's rows, added to `expander`.
    pub(super) fn new(
        expander: &adw::ExpanderRow,
        client: &Weak<Client>,
        audio: &Weak<Audio>,
    ) -> Rc<Self> {
        let finding = finding_row(
            &tr("Leave what usually fails playing. BigSound measures for 5 seconds."),
            "",
        );
        let measure = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("media-playback-start-symbolic")
                    .build(),
            )
            .halign(gtk::Align::Start)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(12)
            .css_classes(["suggested-action"])
            .build();
        let measure_row = gtk::ListBoxRow::builder()
            .child(&measure)
            .activatable(false)
            .focusable(false)
            .build();
        expander.add_row(&finding);
        expander.add_row(&measure_row);
        let stutter = Rc::new(Stutter {
            expander: expander.clone(),
            finding,
            mark: RefCell::default(),
            measure,
            measure_row,
            offered: RefCell::default(),
            running: RefCell::default(),
            client: client.clone(),
            audio: audio.clone(),
        });
        stutter.label_measure(&tr("Measure 5 seconds"));
        let weak = Rc::downgrade(&stutter);
        stutter.measure.connect_clicked(move |_| {
            if let Some(stutter) = weak.upgrade() {
                stutter.measure();
            }
        });
        stutter
    }

    /// Stop a watch still running: what it saw never reaches the rows.
    pub(super) fn stop(&self) {
        if let Some((stop, task)) = self.running.take() {
            stop.stop();
            task.abort();
        }
    }

    /// Label the button `label`, and its row for a screen reader.
    fn label_measure(&self, label: &str) {
        if let Some(content) = self.measure.child().and_downcast::<adw::ButtonContent>() {
            content.set_label(label);
        }
        self.measure_row
            .update_property(&[gtk::accessible::Property::Label(label)]);
    }

    /// Put `mark` before the finding, in place of the one shown.
    fn mark(&self, mark: gtk::Widget) {
        self.finding.add_prefix(&mark);
        if let Some(shown) = self.mark.replace(Some(mark)) {
            self.finding.remove(&shown);
        }
    }

    /// Take the corrections of the last finding away.
    fn clear_offered(&self) {
        for row in self.offered.take() {
            self.expander.remove(&row);
        }
    }

    /// Watch the graph for [`WINDOW`] on a worker, then show what it saw.
    fn measure(self: &Rc<Self>) {
        self.stop();
        self.clear_offered();
        self.mark(adw::Spinner::new().upcast());
        self.finding
            .set_title(&tr("Listening to the sound service…"));
        self.finding.set_subtitle(&tr(
            "Five seconds. Play something while this runs, if you can.",
        ));
        self.measure.set_sensitive(false);
        let (stop, signal) = bigsound_audio::stopper();
        let weak = Rc::downgrade(self);
        let task = glib::spawn_future_local(async move {
            let watched = gio::spawn_blocking(move || bigsound_audio::watch_health(WINDOW, signal))
                .await
                .unwrap_or_else(|_| Err(String::from("the test did not finish")));
            if let Some(stutter) = weak.upgrade() {
                stutter.running.replace(None);
                stutter.show(&watched);
            }
        });
        self.running.replace(Some((stop, task)));
    }

    /// Show the finding, offer its corrections and to measure again.
    fn show(&self, watched: &Result<Health, String>) {
        let ((verdict, found, meaning), cause) = said(watched);
        let (icon, class) = verdict.icon();
        self.mark(
            gtk::Image::builder()
                .icon_name(icon)
                .css_classes([class])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build()
                .upcast(),
        );
        self.finding.set_title(&found);
        self.finding.set_subtitle(&meaning);
        self.label_measure(&tr("Measure again"));
        self.measure.set_sensitive(true);
        if let Some(cause) = cause {
            self.offer(corrections(&cause));
        }
        crate::announce(&self.measure, &found);
    }

    /// A row for each of `adjustments` on the output in use, when that is a
    /// sound card's.
    fn offer(&self, adjustments: &[Adjustment]) {
        let Some(audio) = self.audio.upgrade() else {
            return;
        };
        let node = audio
            .graph()
            .as_ref()
            .and_then(|graph| graph.default_sink())
            .map(|node| node.name.clone());
        let Some(node) = node.filter(|node| device_rules::offered(node)) else {
            return;
        };
        let device = rules::device_name(&self.audio, &node);
        let mut offered = Vec::new();
        for adjustment in adjustments {
            let names = (node.clone(), device.clone());
            let row = rules::rule_row(&self.client, names, *adjustment);
            self.expander.add_row(&row);
            offered.push(row);
        }
        self.offered.replace(offered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every ending has both sentences, its placeholders filled, and claims
    /// an overrun only when the numbers show one. Oracle: the Sound Center's
    /// wording.
    #[test]
    fn every_ending_said() {
        let processing = |took_ms, share| Cause::Processing {
            name: String::from("Noise"),
            period_ms: 21.3,
            took_ms,
            share,
            xruns: 4,
        };
        let (_, over, _) = words_for(&processing(23.1, 1.08));
        assert_eq!(over, "Noise is taking longer than the time available");
        let (_, missed, meaning) = words_for(&processing(19.5, 0.92));
        assert_eq!(missed, "Noise did not finish 4 blocks of sound in time");
        assert!(
            meaning.contains("21.3 ms") && meaning.contains("92%"),
            "{meaning}"
        );
        for cause in [
            Cause::Bluetooth {
                name: String::from("x"),
                xruns: 1,
            },
            Cause::Device {
                name: String::from("x"),
                xruns: 1,
            },
            Cause::PowerSave { seconds: 10 },
            Cause::Unattributed { xruns: 1 },
            Cause::Nothing,
        ] {
            let (_, found, meaning) = words_for(&cause);
            assert!(!found.is_empty() && !meaning.is_empty(), "{cause:?}");
            assert!(
                !format!("{found}{meaning}").contains('{'),
                "{found} {meaning}"
            );
        }
    }

    /// A rule is offered only where one can change what was found.
    #[test]
    fn corrections_fit_the_cause() {
        let both = [Adjustment::KeepAwake, Adjustment::Headroom];
        let late = Cause::Device {
            name: String::from("x"),
            xruns: 2,
        };
        assert_eq!(corrections(&late), both);
        assert_eq!(corrections(&Cause::PowerSave { seconds: 10 }), both);
        assert!(corrections(&Cause::Unattributed { xruns: 1 }).is_empty());
        assert!(corrections(&Cause::Nothing).is_empty());
    }
}
