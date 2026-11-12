//! The Voice cleanup page: which playing programs and browser tabs go
//! through the BigLinux microphone app's noise filter, and that filter's
//! settings. The daemon routes the streams; this page shows its state and
//! sends the person's choices.
use crate::client::{send, Client};
use crate::controls::slider_row;
use crate::daemon::{Command, State, VoiceStream};
use crate::{icon_tile, tr};
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

/// The filter models offered, in menu order, as the microphone app offers
/// them. Its command line also takes `dfn3-ll`, which the menu shows as no
/// selection.
const MODELS: [&str; 2] = ["dfn3", "dpdfnet"];

fn model_names() -> [String; 2] {
    [tr("Light filter"), tr("High quality")]
}

fn model_description(index: usize) -> String {
    match index {
        0 => tr("DFN3: clear voices at the lowest processing cost."),
        _ => tr("DPDFNet: the strongest cleanup, with more processing."),
    }
}

struct StreamRow {
    row: adw::ActionRow,
    icon: gtk::Image,
    remember: gtk::CheckButton,
    switch: gtk::Switch,
    /// The program the remember check stands for; empty when the stream
    /// names none.
    program: Rc<RefCell<String>>,
}

pub struct VoicePage {
    pub page: adw::PreferencesPage,
    status: adw::ActionRow,
    status_icon: gtk::Image,
    playing: adw::PreferencesGroup,
    nothing_playing: adw::ActionRow,
    streams: RefCell<BTreeMap<u64, StreamRow>>,
    remembered: adw::PreferencesGroup,
    programs: RefCell<BTreeMap<String, adw::ActionRow>>,
    settings: adw::PreferencesGroup,
    model: adw::ComboRow,
    intensity: gtk::Scale,
    mono: adw::SwitchRow,
    client: Weak<Client>,
    updating: Rc<Cell<bool>>,
}

/// What a row calls a stream. Chromium names every tab "Playback", so such
/// streams, and any that share a title with another of their program, are
/// told apart by number.
fn stream_labels(streams: &[VoiceStream]) -> HashMap<u64, (String, String)> {
    let mut labels = HashMap::new();
    let mut numbers: HashMap<&str, u32> = HashMap::new();
    for stream in streams {
        let name = if !stream.application.is_empty() {
            stream.application.clone()
        } else if !stream.program.is_empty() {
            stream.program.clone()
        } else {
            tr("Unknown program")
        };
        let generic = stream.title.is_empty()
            || stream.title == "Playback"
            || streams.iter().any(|other| {
                other.serial != stream.serial
                    && other.program == stream.program
                    && other.title == stream.title
            });
        let label = if generic {
            let number = numbers.entry(stream.program.as_str()).or_insert(0);
            *number += 1;
            (
                tr("{program} – audio {number}")
                    .replace("{program}", &name)
                    .replace("{number}", &number.to_string()),
                String::new(),
            )
        } else {
            (name, stream.title.clone())
        };
        labels.insert(stream.serial, label);
    }
    labels
}

/// The icon, title and explanation of voice cleanup's state.
pub fn status(state: &State) -> (&'static str, String, String) {
    match state.voice.as_str() {
        "missing" => (
            "dialog-information-symbolic",
            tr("Needs the BigLinux microphone app"),
            tr("Voice cleanup uses the noise filter of the BigLinux microphone app. Install or update the biglinux-noise-reduction-pipewire package."),
        ),
        "not-loaded" => (
            "dialog-warning-symbolic",
            tr("Voice cleanup is not active yet"),
            tr("BigSound's part of the audio system has not loaded. Log out and back in, or run: systemctl --user restart wireplumber.service"),
        ),
        "unavailable" => (
            "dialog-warning-symbolic",
            tr("The noise filter failed"),
            format!(
                "{}\n{}",
                state.voice_error,
                tr("Turn a program off and on to try again.")
            ),
        ),
        "starting" => (
            "content-loading-symbolic",
            tr("Starting the noise filter"),
            tr("The chosen programs play without cleaning until it runs."),
        ),
        "running" => (
            "emblem-ok-symbolic",
            tr("Cleaning the chosen programs"),
            tr("Turn a program off to hear it as it is."),
        ),
        _ => (
            "audio-input-microphone-symbolic",
            tr("Off"),
            tr("Turn on a program below to clean its voices."),
        ),
    }
}

impl VoicePage {
    pub fn new(client: Weak<Client>, updating: Rc<Cell<bool>>) -> Rc<Self> {
        let page = adw::PreferencesPage::new();

        let intro = adw::PreferencesGroup::builder()
            .description(tr(
                "Removes background noise from the voices of the programs and browser tabs you choose. Everything else plays as it is.",
            ))
            .build();
        let status = adw::ActionRow::new();
        status.set_use_markup(false);
        status.set_subtitle_lines(4);
        let status_icon = icon_tile(&gtk::gio::ThemedIcon::new(
            "audio-input-microphone-symbolic",
        ));
        status.add_prefix(&status_icon);
        intro.add(&status);
        page.add(&intro);

        let playing = adw::PreferencesGroup::builder()
            .title(tr("Playing now"))
            .build();
        let nothing_playing = adw::ActionRow::builder()
            .title(tr("No program is playing sound"))
            .subtitle(tr("Programs and browser tabs appear here while they play."))
            .build();
        nothing_playing.set_subtitle_lines(2);
        playing.add(&nothing_playing);
        page.add(&playing);

        let remembered = adw::PreferencesGroup::builder()
            .title(tr("Remembered programs"))
            .description(tr("Their voices are cleaned every time they play."))
            .build();
        remembered.set_visible(false);
        page.add(&remembered);

        let settings = adw::PreferencesGroup::builder()
            .title(tr("Noise filter"))
            .description(tr("Applies to every program whose voices are cleaned."))
            .build();
        let names = model_names();
        let model = adw::ComboRow::builder()
            .title(tr("Model"))
            .model(&gtk::StringList::new(&names.each_ref().map(String::as_str)))
            .build();
        settings.add(&model);
        let intensity = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
        intensity.set_draw_value(false);
        intensity.update_property(&[gtk::accessible::Property::Label(&tr("Intensity"))]);
        let percent = gtk::Label::new(Some("0%"));
        {
            let percent = percent.clone();
            intensity.connect_value_changed(move |scale| {
                percent.set_text(&format!("{:.0}%", scale.value()));
            });
        }
        let intensity_row = slider_row(
            &tr("Intensity"),
            &tr("How much noise is removed"),
            &percent,
            &intensity,
            None,
        );
        settings.add(&intensity_row);
        let mono = adw::SwitchRow::builder()
            .title(tr("Mono"))
            .subtitle(tr(
                "Combines the channels: less processing, no stereo separation",
            ))
            .build();
        settings.add(&mono);
        page.add(&settings);

        let voice = Rc::new(VoicePage {
            page,
            status,
            status_icon,
            playing,
            nothing_playing,
            streams: RefCell::new(BTreeMap::new()),
            remembered,
            programs: RefCell::new(BTreeMap::new()),
            settings,
            model,
            intensity,
            mono,
            client,
            updating,
        });
        {
            let client = voice.client.clone();
            let updating = voice.updating.clone();
            voice.model.connect_selected_notify(move |row| {
                if let Some(model) = MODELS.get(row.selected() as usize) {
                    if !updating.get() {
                        send(
                            &client,
                            row,
                            Command::VoiceSetting("model", model.to_string()),
                        );
                    }
                }
            });
        }
        {
            let client = voice.client.clone();
            let updating = voice.updating.clone();
            voice.intensity.connect_value_changed(move |scale| {
                if !updating.get() {
                    let percent = scale.value().round().to_string();
                    send(&client, scale, Command::VoiceSetting("intensity", percent));
                }
            });
        }
        {
            let client = voice.client.clone();
            let updating = voice.updating.clone();
            voice.mono.connect_active_notify(move |row| {
                if !updating.get() {
                    let channels = if row.is_active() { "mono" } else { "stereo" };
                    send(
                        &client,
                        row,
                        Command::VoiceSetting("channels", channels.into()),
                    );
                }
            });
        }
        voice
    }

    /// Show `state`; called with the shared `updating` flag set.
    pub fn sync(&self, state: &State) {
        let usable = !matches!(state.voice.as_str(), "missing" | "not-loaded");
        let (icon, title, subtitle) = status(state);
        self.status_icon.set_icon_name(Some(icon));
        self.status.set_title(&title);
        self.status.set_subtitle(&subtitle);
        // A failure's text can be copied into a report.
        self.status
            .set_subtitle_selectable(state.voice == "unavailable");

        self.sync_streams(&state.voice_streams, &state.voice_programs, usable);
        self.sync_programs(&state.voice_programs, usable);

        // Shown once the microphone app has reported them.
        self.settings.set_visible(!state.voice_model.is_empty());
        self.settings.set_sensitive(usable);
        match MODELS.iter().position(|model| *model == state.voice_model) {
            Some(index) => {
                self.model.set_selected(index as u32);
                self.model.set_subtitle(&model_description(index));
            }
            None => {
                self.model.set_selected(gtk::INVALID_LIST_POSITION);
                self.model.set_subtitle(&state.voice_model);
            }
        }
        self.intensity.set_value(f64::from(state.voice_intensity));
        self.mono.set_active(state.voice_channels == "mono");
    }

    fn sync_streams(&self, streams: &[VoiceStream], programs: &[String], usable: bool) {
        let labels = stream_labels(streams);
        let mut rows = self.streams.borrow_mut();
        rows.retain(|serial, row| {
            let playing = streams.iter().any(|stream| stream.serial == *serial);
            if !playing {
                self.playing.remove(&row.row);
            }
            playing
        });
        for stream in streams {
            let row = rows
                .entry(stream.serial)
                .or_insert_with(|| self.stream_row(stream.serial));
            let (title, subtitle) = &labels[&stream.serial];
            row.row.set_title(title);
            row.row.set_subtitle(subtitle);
            row.icon.set_icon_name(Some(if stream.icon.is_empty() {
                "audio-x-generic-symbolic"
            } else {
                &stream.icon
            }));
            big_gtk_kit::switch::set_active(&row.switch, stream.cleaned);
            row.switch
                .update_property(&[gtk::accessible::Property::Label(
                    &tr("Clean the voices of {stream}").replace("{stream}", title),
                )]);
            row.switch.set_sensitive(usable);
            let program = if stream.application.is_empty() {
                &stream.program
            } else {
                &stream.application
            };
            *row.program.borrow_mut() = stream.program.clone();
            row.remember.set_active(programs.contains(&stream.program));
            row.remember
                .set_sensitive(usable && !stream.program.is_empty() && stream.cleaned);
            row.remember
                .update_property(&[gtk::accessible::Property::Label(
                    &tr("Remember for {program}").replace("{program}", program),
                )]);
        }
        self.nothing_playing.set_visible(streams.is_empty());
    }

    /// A row for one stream; [`Self::sync_streams`] fills it in.
    fn stream_row(&self, serial: u64) -> StreamRow {
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title_lines(2);
        row.set_subtitle_lines(1);
        let icon = gtk::Image::new();
        icon.set_pixel_size(32);
        row.add_prefix(&icon);
        let remember = gtk::CheckButton::with_label(&tr("Remember"));
        remember.set_tooltip_text(Some(&tr("Remember for this program")));
        remember.set_valign(gtk::Align::Center);
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        row.add_suffix(&remember);
        row.add_suffix(&switch);
        row.set_activatable_widget(Some(&switch));
        // The row names the switch after its title; the label set in
        // sync_streams says what it does.
        switch.reset_relation(gtk::AccessibleRelation::LabelledBy);
        let program = Rc::new(RefCell::new(String::new()));
        {
            let client = self.client.clone();
            let updating = self.updating.clone();
            switch.connect_active_notify(move |switch| {
                if !updating.get() {
                    send(
                        &client,
                        switch,
                        Command::VoiceStream(serial, switch.is_active()),
                    );
                }
            });
        }
        {
            let client = self.client.clone();
            let updating = self.updating.clone();
            let program = program.clone();
            remember.connect_toggled(move |check| {
                let program = program.borrow().clone();
                if !updating.get() && !program.is_empty() {
                    send(
                        &client,
                        check,
                        Command::VoiceProgram(program, check.is_active()),
                    );
                }
            });
        }
        // Rows stay in the order of the streams, oldest first.
        self.playing.add(&row);
        StreamRow {
            row,
            icon,
            remember,
            switch,
            program,
        }
    }

    fn sync_programs(&self, programs: &[String], usable: bool) {
        let mut rows = self.programs.borrow_mut();
        rows.retain(|program, row| {
            let kept = programs.contains(program);
            if !kept {
                self.remembered.remove(row);
            }
            kept
        });
        for program in programs {
            rows.entry(program.clone()).or_insert_with(|| {
                let row = adw::ActionRow::builder().title(program).build();
                row.set_use_markup(false);
                let forget = gtk::Button::with_label(&tr("Forget"));
                forget.set_valign(gtk::Align::Center);
                forget.update_property(&[gtk::accessible::Property::Label(
                    &tr("Forget {program}").replace("{program}", program),
                )]);
                let client = self.client.clone();
                let name = program.clone();
                forget.connect_clicked(move |button| {
                    send(&client, button, Command::VoiceProgram(name.clone(), false));
                });
                row.add_suffix(&forget);
                self.remembered.add(&row);
                row
            });
        }
        for row in rows.values() {
            row.set_sensitive(usable);
        }
        self.remembered.set_visible(!programs.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(serial: u64, program: &str, application: &str, title: &str) -> VoiceStream {
        VoiceStream {
            serial,
            program: program.into(),
            application: application.into(),
            icon: String::new(),
            title: title.into(),
            cleaned: false,
        }
    }

    #[test]
    fn chromium_tabs_are_numbered() {
        let streams = [
            stream(5, "chromium", "Chromium", "Playback"),
            stream(6, "firefox", "Firefox", "Lecture - YouTube"),
            stream(7, "chromium", "Chromium", "Playback"),
            stream(8, "firefox", "Firefox", "Song"),
            stream(9, "firefox", "Firefox", "Song"),
            stream(10, "", "", ""),
        ];
        let labels = stream_labels(&streams);
        let label = |serial: u64| {
            let (title, subtitle) = &labels[&serial];
            (title.as_str(), subtitle.as_str())
        };
        assert_eq!(label(5), ("Chromium – audio 1", ""));
        assert_eq!(label(7), ("Chromium – audio 2", ""));
        assert_eq!(label(6), ("Firefox", "Lecture - YouTube"));
        assert_eq!(label(8), ("Firefox – audio 1", ""));
        assert_eq!(label(9), ("Firefox – audio 2", ""));
        assert_eq!(label(10), ("Unknown program – audio 1", ""));
    }
}
