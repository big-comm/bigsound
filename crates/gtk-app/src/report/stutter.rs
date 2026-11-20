//! "When the sound cuts out": the report's page that watches the graph's
//! timings for a few seconds while it is shown, then says in one sentence
//! what was late, with the evidence under it. Leaving the page or closing
//! the report stops a watch still running.

use super::{fact, rules, verdict_row, Verdict};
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
    format!("{} ms", crate::controls::decimal(value, 1))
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

/// The rows of what the test measured: the clock everything worked against,
/// then the nodes that ran, the most interrupted first.
fn evidence_rows(health: &Health) -> Vec<adw::ActionRow> {
    if health.cycles == 0 {
        return vec![fact(
            &tr("Cycles seen"),
            &tr("The sound service reported no timings at all during the test"),
            "0",
        )];
    }
    let mut rows = Vec::new();
    if let Some((low, high)) = health.period_ms {
        let steady = (high - low).abs() < 0.05;
        let (subtitle, value) = if steady {
            (
                tr("How long every program below had to be ready"),
                milliseconds(high),
            )
        } else {
            (
                tr("It changed while the test ran, so programs below had different amounts"),
                format!("{} – {}", milliseconds(low), milliseconds(high)),
            )
        };
        rows.push(fact(
            &tr("Time available for each block"),
            &subtitle,
            &value,
        ));
    }
    if let (Some(quantum), Some(rate)) = (health.quantum, health.rate) {
        rows.push(fact(
            &tr("Block size at the end of the test"),
            &tr("Frames per block, and the sampling rate they are played at"),
            &format!("{quantum} @ {rate} Hz"),
        ));
    }
    rows.push(fact(
        &tr("Cycles the sound service itself missed"),
        &tr("Over {cycles} cycles in {seconds} seconds. Each program below has its own count.")
            .replace("{cycles}", &health.cycles.to_string())
            .replace("{seconds}", &health.window.as_secs().to_string()),
        &health.xruns.to_string(),
    ));
    rows.push(fact(
        &tr("Busiest the sound got"),
        &tr("The share of the available time the whole computer's sound was using"),
        &percent(f64::from(health.load)),
    ));
    rows.extend(node_rows(health));
    rows
}

/// A row for each node that ran, the most interrupted first, and not forty
/// of them.
fn node_rows(health: &Health) -> Vec<adw::ActionRow> {
    let mut rows = Vec::new();
    for node in health.nodes.iter().take(8) {
        let Some(busy) = node.worst_busy else {
            continue;
        };
        let share = node
            .worst_busy_ratio
            .map(|ratio| format!(" ({})", percent(ratio)))
            .unwrap_or_default();
        let subtitle = match (node.driver, node.xruns) {
            (true, 0) => tr("Sets the pace for everything else, and was never late"),
            (true, count) => counted(
                "Was late {count} time: the device or the system, not a program",
                "Was late {count} times: the device or the system, not a program",
                count,
            ),
            (false, 0) => tr("Carried by the pace, and always finished in time"),
            (false, count) => counted(
                "Did not finish in time {count} time",
                "Did not finish in time {count} times",
                count,
            ),
        };
        rows.push(fact(
            &node.name,
            &subtitle,
            &format!("{}{share}", milliseconds(busy as f64 / 1e6)),
        ));
    }
    rows
}

/// The page, and the watch it runs while shown.
pub(super) struct Stutter {
    pub(super) page: adw::NavigationPage,
    finding: adw::PreferencesGroup,
    /// The rule worth trying for the finding, when there is one.
    next: adw::PreferencesGroup,
    earlier: adw::PreferencesGroup,
    evidence: adw::PreferencesGroup,
    /// The watch running and the task waiting for it.
    running: RefCell<Option<(StopWatching, glib::JoinHandle<()>)>>,
    /// Restarts WirePlumber for a rule.
    client: Weak<Client>,
    /// The window's reading, for the output in use.
    audio: Weak<Audio>,
}

impl Stutter {
    pub(super) fn new(client: &Weak<Client>, audio: &Weak<Audio>) -> Rc<Self> {
        let finding = adw::PreferencesGroup::new();
        let next = adw::PreferencesGroup::builder().visible(false).build();
        let earlier = adw::PreferencesGroup::builder()
            .title(tr("Earlier test"))
            .visible(false)
            .build();
        let evidence = adw::PreferencesGroup::builder()
            .title(tr("What the test measured"))
            .visible(false)
            .build();
        let column = super::column();
        column.append(&finding);
        column.append(&next);
        column.append(&earlier);
        column.append(&evidence);
        let page = super::subpage(&tr("When the sound cuts out"), &column);
        let stutter = Rc::new(Stutter {
            page,
            finding,
            next,
            earlier,
            evidence,
            running: RefCell::default(),
            client: client.clone(),
            audio: audio.clone(),
        });
        let weak = Rc::downgrade(&stutter);
        stutter.page.connect_shown(move |_| {
            if let Some(stutter) = weak.upgrade() {
                super::clear(&stutter.earlier);
                stutter.earlier.set_visible(false);
                stutter.measure();
            }
        });
        let weak = Rc::downgrade(&stutter);
        stutter.page.connect_hidden(move |_| {
            if let Some(stutter) = weak.upgrade() {
                stutter.stop();
            }
        });
        stutter
    }

    /// Stop a watch still running: what it saw never reaches the page.
    pub(super) fn stop(&self) {
        if let Some((stop, task)) = self.running.take() {
            stop.stop();
            task.abort();
        }
    }

    /// Watch the graph for [`WINDOW`] on a worker, then show what it saw.
    fn measure(self: &Rc<Self>) {
        self.stop();
        super::clear(&self.finding);
        super::clear(&self.next);
        self.next.set_visible(false);
        super::clear(&self.evidence);
        self.evidence.set_visible(false);
        self.finding.add(&super::asking(
            &tr("Listening to the sound service…"),
            &tr("Five seconds. Play something while this runs, if you can."),
        ));
        let (stop, signal) = bigsound_audio::stopper();
        let weak = Rc::downgrade(self);
        let task = glib::spawn_future_local(async move {
            let watched = gio::spawn_blocking(move || bigsound_audio::watch_health(WINDOW, signal))
                .await
                .unwrap_or_else(|_| Err(String::from("the test did not finish")));
            if let Some(stutter) = weak.upgrade() {
                stutter.running.replace(None);
                stutter.show(watched);
            }
        });
        self.running.replace(Some((stop, task)));
    }

    /// Show the finding, offer to measure again, and fill the evidence.
    fn show(self: &Rc<Self>, watched: Result<Health, String>) {
        super::clear(&self.finding);
        let row = match &watched {
            Ok(health) if health.cycles == 0 => verdict_row(
                Verdict::Note,
                &tr("Nothing played during the test"),
                &tr("The sound service runs no cycles while nothing plays, so there was nothing to time. Play something and measure again."),
            ),
            Ok(health) => {
                let cause = bigsound_audio::cause_of(health, bigsound_audio::power_save());
                self.offer_rule(&cause);
                let (outcome, found, meaning) = words_for(&cause);
                verdict_row(outcome, &found, &meaning)
            }
            Err(cause) => verdict_row(
                Verdict::Bad,
                &tr("This computer cannot report its sound timings"),
                &tr("The sound service is not publishing them, so there is nothing to measure: {cause}.")
                    .replace("{cause}", cause),
            ),
        };
        let again = gtk::Button::builder()
            .label(tr("Measure again"))
            .valign(gtk::Align::Center)
            .build();
        row.add_suffix(&again);
        let weak = Rc::downgrade(self);
        let finding = row.downgrade();
        again.connect_clicked(move |again| {
            if let (Some(stutter), Some(finding)) = (weak.upgrade(), finding.upgrade()) {
                finding.remove(again);
                stutter.finding.remove(&finding);
                super::clear(&stutter.earlier);
                stutter.earlier.add(&finding);
                stutter.earlier.set_visible(true);
                stutter.measure();
                // The pressed button is gone; the focus stays on its finding.
                finding.grab_focus();
            }
        });
        self.finding.add(&row);
        crate::announce(&row, &row.title());
        if let Ok(health) = watched {
            for row in evidence_rows(&health) {
                self.evidence.add(&row);
            }
            self.evidence.set_visible(true);
        }
    }
}

impl Stutter {
    /// The rule worth trying for `cause` on the output in use, when that is
    /// a sound card's: more buffering for a device that was late, kept
    /// awake for one that sleeps when quiet.
    fn offer_rule(self: &Rc<Self>, cause: &Cause) {
        let adjustment = match cause {
            Cause::Device { .. } => Adjustment::Headroom,
            Cause::PowerSave { .. } => Adjustment::KeepAwake,
            _ => return,
        };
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
        let row = rules::rule_row(&self.client, (node, device), adjustment);
        self.next.add(&row);
        self.next.set_visible(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every ending has both sentences, its placeholders filled, and claims
    /// an overrun only when the numbers show one. Oracle: the Sound Centre's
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
}
