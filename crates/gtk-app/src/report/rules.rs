//! The WirePlumber rules "The sound stutters or takes a moment to start" offers for the
//! output in use, and the support report's page of those in force. A rule
//! takes effect when
//! WirePlumber restarts, which stops the sound for a moment: each change
//! asks first, then writes or removes the rule and restarts WirePlumber.

use crate::audio::Audio;
use crate::client::Client;
use crate::naming::naming;
use crate::tr;
use big_gtk_kit::alert::Alert;
use bigsound_core::device_rules::{self, Adjustment};
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// A rule's title and what it does to `device`.
pub(super) fn words(adjustment: Adjustment, device: &str) -> (String, String) {
    match adjustment {
        Adjustment::Headroom => (
            tr("Make the sound steadier (with a little delay)"),
            tr("More buffer"),
        ),
        Adjustment::KeepAwake => (
            tr("Do not let the speaker switch itself off"),
            tr("Keeps {device} on between one sound and the next").replace("{device}", device),
        ),
    }
}

/// The name the pages give the node named `node`, or that name.
pub(super) fn device_name(audio: &Weak<Audio>, node: &str) -> String {
    let audio = audio.upgrade();
    let graph = audio.as_ref().map(|audio| audio.graph());
    graph
        .as_ref()
        .and_then(|graph| graph.as_ref())
        .and_then(|graph| {
            let found = graph.nodes().find(|found| found.name == node)?;
            Some(naming(graph, found).name)
        })
        .unwrap_or_else(|| node.to_owned())
}

/// Whether the rule is written; the error is the cause, said.
pub(super) async fn in_force(node: &str, adjustment: Adjustment) -> Result<bool, String> {
    let node = node.to_owned();
    gio::spawn_blocking(move || device_rules::in_force(&node, adjustment))
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("the check did not finish")))
        .map_err(|error| error.to_string())
}

/// Ask over `widget`, then write the rule `adjustment` for `node`, named
/// `device` (`wanted`), or remove it, and restart WirePlumber through
/// `client`. `None` when the person said no or the file did not change,
/// else whether WirePlumber restarted; a failure is said over `widget`.
pub(super) async fn change(
    widget: &gtk::Widget,
    client: &Weak<Client>,
    (node, device): (&str, &str),
    adjustment: Adjustment,
    wanted: bool,
) -> Option<bool> {
    let (body, accept) = if wanted {
        (
            tr(
                "BigSound writes a rule for {device} in the sound service's settings, then restarts the sound service to use it. The sound stops for a moment: finish calls and recordings first. You can remove the rule here or from the support report.",
            ),
            tr("Write and restart"),
        )
    } else {
        (
            tr(
                "BigSound removes its rule for {device} from the sound service's settings, then restarts the sound service. The sound stops for a moment: finish calls and recordings first.",
            ),
            tr("Remove and restart"),
        )
    };
    let alert = Alert::new(
        Some(widget),
        Some(&tr("Restart the sound service?")),
        Some(&body.replace("{device}", device)),
    );
    alert.add_response("cancel", &tr("Cancel"));
    alert.add_response("restart", &accept);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    if alert.choose_future().await != "restart" {
        return None;
    }
    let owned = node.to_owned();
    let written = gio::spawn_blocking(move || device_rules::set(&owned, adjustment, wanted))
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("the change did not finish")));
    if let Err(error) = written {
        crate::show_error(widget, &tr("Could not change the rule"), &error.to_string());
        return None;
    }
    let Some(client) = client.upgrade() else {
        return Some(false);
    };
    if let Err(error) = client.restart_wireplumber().await {
        crate::show_error(
            widget,
            &tr("Could not restart the sound service"),
            &tr("The change is saved and takes effect when the sound service next starts: {cause}")
                .replace("{cause}", &crate::cause(&error)),
        );
        return Some(false);
    }
    Some(true)
}

/// The row that offers one rule for one node, and what it last read of it.
struct RuleOffer {
    row: glib::WeakRef<adw::ActionRow>,
    button: glib::WeakRef<gtk::Button>,
    node: String,
    device: String,
    adjustment: Adjustment,
    client: Weak<Client>,
    /// Whether the rule is written; `None` until read, or when it cannot be.
    written: Cell<Option<bool>>,
}

impl RuleOffer {
    /// Read whether the rule is written, and label the button for it; its
    /// accessible name adds the rule, which two rows side by side need.
    async fn read(&self) {
        let state = in_force(&self.node, self.adjustment).await;
        let (Some(button), Some(row)) = (self.button.upgrade(), self.row.upgrade()) else {
            return;
        };
        self.written.set(state.as_ref().ok().copied());
        let label = match state {
            Ok(true) => tr("Undo"),
            Ok(false) => tr("Try it"),
            Err(cause) => {
                row.set_subtitle(
                    &tr("The rule's file could not be read: {cause}").replace("{cause}", &cause),
                );
                tr("Could not check")
            }
        };
        button.set_label(&label);
        // A button names itself after its label by a relation, which
        // outranks a label.
        button.reset_relation(gtk::AccessibleRelation::LabelledBy);
        button.update_property(&[gtk::accessible::Property::Label(&format!(
            "{label}: {}",
            row.title()
        ))]);
        button.set_sensitive(self.written.get().is_some());
    }

    /// Write the rule, or remove it when written, and say what changed.
    async fn toggle(&self, button: gtk::Button) {
        let Some(was) = self.written.get() else {
            return;
        };
        button.set_sensitive(false);
        let widget = button.clone().upcast::<gtk::Widget>();
        let names = (self.node.as_str(), self.device.as_str());
        let changed = change(&widget, &self.client, names, self.adjustment, !was).await;
        self.read().await;
        if changed == Some(true) {
            let said = if was {
                tr("The rule is removed, and the sound service restarted.")
            } else {
                tr(
                    "The rule is written, and the sound service restarted. Measure again to compare.",
                )
            };
            crate::announce(&button, &said);
        }
    }
}

/// The row that offers the rule `adjustment` for `node`, named `device`,
/// with the button that writes it or, once written, undoes it.
pub(super) fn rule_row(
    client: &Weak<Client>,
    (node, device): (String, String),
    adjustment: Adjustment,
) -> adw::ActionRow {
    let (title, effect) = words(adjustment, &device);
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(effect)
        .use_markup(false)
        .title_lines(0)
        .subtitle_lines(0)
        .build();
    let button = gtk::Button::builder()
        .label(tr("Checking…"))
        .sensitive(false)
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&button);
    // The button's handler holds the offer, which holds its widgets weakly.
    let offer = Rc::new(RuleOffer {
        row: row.downgrade(),
        button: button.downgrade(),
        node,
        device,
        adjustment,
        client: client.clone(),
        written: Cell::new(None),
    });
    let reading = Rc::clone(&offer);
    glib::spawn_future_local(async move { reading.read().await });
    button.connect_clicked(move |button| {
        let (offer, button) = (Rc::clone(&offer), button.clone());
        glib::spawn_future_local(async move { offer.toggle(button).await });
    });
    row
}

/// The report's page of the rules in force, each with Remove, and the row
/// that opens it and counts them.
pub(super) struct RulesInForce {
    pub(super) page: adw::NavigationPage,
    pub(super) row: adw::ActionRow,
    group: adw::PreferencesGroup,
    client: Weak<Client>,
    audio: Weak<Audio>,
}

impl RulesInForce {
    pub(super) fn new(client: &Weak<Client>, audio: &Weak<Audio>) -> Rc<Self> {
        let title = tr("Rules BigSound wrote");
        let group = adw::PreferencesGroup::builder()
            .description(tr(
                "The sound service applies these to the device each names. Removing one undoes it.",
            ))
            .build();
        let column = super::column();
        column.append(&group);
        Rc::new(RulesInForce {
            page: super::subpage(&title, &column),
            row: super::leading_row(&title, ""),
            group,
            client: client.clone(),
            audio: audio.clone(),
        })
    }

    /// Read the rules in force, list them in place of the last reading and
    /// count them on the row.
    pub(super) fn fill(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(device_rules::every_in_force).await;
            let Some(in_force) = weak.upgrade() else {
                return;
            };
            super::clear(&in_force.group);
            let found =
                found.unwrap_or_else(|_| Err(std::io::Error::other("the check did not finish")));
            let rules = match found {
                Ok(rules) => rules,
                Err(error) => {
                    let unread = tr("The rules BigSound wrote could not be read");
                    in_force.row.set_subtitle(&unread);
                    in_force.group.add(&super::verdict_row(
                        super::Verdict::Bad,
                        &unread,
                        &error.to_string(),
                    ));
                    return;
                }
            };
            for (node, adjustment) in &rules {
                in_force.group.add(&in_force.rule(node, *adjustment));
            }
            let count = if rules.is_empty() {
                in_force.group.add(&super::finding_row(&tr("None now"), ""));
                tr("None now")
            } else {
                gettextrs::ngettext(
                    "{count} rule",
                    "{count} rules",
                    u32::try_from(rules.len()).unwrap_or(u32::MAX),
                )
                .replace("{count}", &rules.len().to_string())
            };
            in_force.row.set_subtitle(&count);
        });
    }

    fn rule(self: &Rc<Self>, node: &str, adjustment: Adjustment) -> adw::ActionRow {
        let device = device_name(&self.audio, node);
        let row = adw::ActionRow::builder()
            .title(words(adjustment, &device).0)
            .subtitle(&device)
            .use_markup(false)
            .subtitle_selectable(true)
            .build();
        let remove = gtk::Button::builder()
            .label(tr("Remove"))
            .valign(gtk::Align::Center)
            .build();
        // A button names itself after its label by a relation, which
        // outranks a label.
        remove.reset_relation(gtk::AccessibleRelation::LabelledBy);
        remove.update_property(&[gtk::accessible::Property::Label(
            &tr("Remove the rule for {device}").replace("{device}", &device),
        )]);
        row.add_suffix(&remove);
        let (weak, node) = (Rc::downgrade(self), node.to_owned());
        remove.connect_clicked(move |remove| {
            let (weak, node, device) = (weak.clone(), node.clone(), device.clone());
            let remove = remove.clone();
            glib::spawn_future_local(async move {
                let Some(client) = weak.upgrade().map(|in_force| in_force.client.clone()) else {
                    return;
                };
                remove.set_sensitive(false);
                let widget = remove.clone().upcast::<gtk::Widget>();
                change(&widget, &client, (&node, &device), adjustment, false).await;
                remove.set_sensitive(true);
                if let Some(in_force) = weak.upgrade() {
                    in_force.fill();
                }
            });
        });
        row
    }
}
