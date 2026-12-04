//! "Where the sound goes": the report's page that writes each path in words,
//! from the program to its device with whatever sits between named in the
//! middle. It draws the reading the window already keeps, when shown and on
//! Refresh, so it adds no PipeWire connection and runs nothing while idle.
//!
//! ```text
//! Firefox → Headphones
//! Microphone → Noise reduction → Discord
//! ```

use super::{Verdict, fact, verdict_row};
use crate::audio::Audio;
use crate::tr;
use bigsound_audio::{GlobalId, Graph};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::{Rc, Weak};

/// A device with each path through it in words.
fn device_row(graph: &Graph, label: &str, paths: &[Vec<GlobalId>]) -> adw::ExpanderRow {
    let count = u32::try_from(paths.len()).unwrap_or(u32::MAX);
    let row = adw::ExpanderRow::builder()
        .title(label)
        .subtitle(
            gettextrs::ngettext(
                "{count} thing is connected to it",
                "{count} things are connected to it",
                count,
            )
            .replace("{count}", &count.to_string()),
        )
        .expanded(true)
        .use_markup(false)
        .build();
    // libadwaita names the header only; a screen reader reaches the row too.
    row.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(label)]);
    // A right-to-left language reads a path from the right, so its arrows
    // point left. The mark sets the line's direction to the application's, and
    // each name is isolated, so a name in the other script never pulls the
    // arrows into its run or reorders its neighbors.
    let (mark, arrow) = if gtk::Widget::default_direction() == gtk::TextDirection::Rtl {
        ('\u{200F}', "\u{2069} ← \u{2068}")
    } else {
        ('\u{200E}', "\u{2069} → \u{2068}")
    };
    for path in paths {
        row.add_row(
            &adw::ActionRow::builder()
                .title(format!(
                    "{mark}\u{2068}{}\u{2069}",
                    graph.path_in_words(path, arrow)
                ))
                .title_selectable(true)
                .use_markup(false)
                .build(),
        );
    }
    row
}

/// The page and the window's reading it draws.
pub(super) struct Paths {
    pub(super) page: adw::NavigationPage,
    playback: adw::PreferencesGroup,
    capture: adw::PreferencesGroup,
    identity: adw::PreferencesGroup,
    audio: Weak<Audio>,
}

impl Paths {
    pub(super) fn new(audio: &Weak<Audio>) -> Rc<Self> {
        let playback = adw::PreferencesGroup::builder()
            .title(tr("What you hear"))
            .description(tr(
                "Sound travels left to right. Anything between the two ends is on the way.",
            ))
            .build();
        let capture = adw::PreferencesGroup::builder()
            .title(tr("What is heard from you"))
            .build();
        let identity = adw::PreferencesGroup::builder()
            .title(tr("The names the sound service uses"))
            .build();
        let refresh = gtk::Button::builder()
            .label(tr("Refresh"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        playback.set_header_suffix(Some(&refresh));
        let column = super::column();
        column.append(&playback);
        column.append(&capture);
        column.append(&identity);
        let paths = Rc::new(Paths {
            page: super::subpage(&tr("Where the sound goes"), &column),
            playback,
            capture,
            identity,
            audio: audio.clone(),
        });
        let weak = Rc::downgrade(&paths);
        paths.page.connect_shown(move |_| {
            if let Some(paths) = weak.upgrade() {
                paths.fill();
            }
        });
        let weak = Rc::downgrade(&paths);
        refresh.connect_clicked(move |_| {
            if let Some(paths) = weak.upgrade() {
                paths.fill();
            }
        });
        paths
    }

    /// Draw the window's current reading in place of the last one.
    fn fill(&self) {
        for group in [&self.playback, &self.capture, &self.identity] {
            super::clear(group);
        }
        let audio = self.audio.upgrade();
        let reading = audio.as_ref().map(|audio| audio.graph());
        let Some(graph) = reading.as_ref().and_then(|graph| graph.as_ref()) else {
            self.playback.add(&verdict_row(
                Verdict::Bad,
                &tr("The sound service did not answer"),
                &tr("There is nothing to draw until it does."),
            ));
            self.capture.set_visible(false);
            self.identity.set_visible(false);
            return;
        };
        for (group, capturing) in [(&self.playback, false), (&self.capture, true)] {
            let mut drawn = false;
            for device in graph.endpoints(capturing) {
                let paths = graph.paths_through(device, capturing);
                let Some(node) = graph.node(device).filter(|_| !paths.is_empty()) else {
                    continue;
                };
                drawn = true;
                group.add(&device_row(graph, &node.label, &paths));
            }
            if !drawn {
                let found = if capturing {
                    tr("Nothing is listening")
                } else {
                    tr("Nothing is playing")
                };
                group.add(&verdict_row(
                    Verdict::Good,
                    &found,
                    &tr("Paths appear here while something is using the sound."),
                ));
            }
            group.set_visible(true);
        }
        // The identifiers a bug report needs and the sentences above leave out.
        let mut named: Vec<&bigsound_audio::Node> = graph.nodes().collect();
        named.sort_by_key(|node| node.id);
        for node in named {
            self.identity.add(&fact(
                &node.label,
                node.media_class.as_deref().unwrap_or_default(),
                &node.id.to_string(),
            ));
        }
        self.identity.set_visible(true);
    }
}
