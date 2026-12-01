//! `bigsound-app`, BigSound's GTK 4 + libadwaita window.
//!
//! A sidebar of pages, each with its state as the subtitle, beside the page
//! chosen; a status page until BigSound's state is read. The window opens at
//! once; `--input` opens it on Speak, or turns the window already open to
//! it, for the Plasma microphone applet's "Open settings…".
//!
//! It reads and changes BigSound as the `bigsound` command does, through
//! `bigsound-core` (the files under `~/.config/bigsound`, changed under
//! their lock) and `bigsound-audio` (the PipeWire graph, what
//! `processing.lua` tells, and the `bigsound-devices` mirror), off the main
//! loop, writes in order and slider bursts coalesced. The mixer pages read
//! and change PipeWire directly through `bigsound-audio`. A SOFA file
//! loaded is built into a head model by the `bigsound` command beside this
//! program, run as a confined child (see `bigsound_core::heads`). Voice
//! changes the same files and metadata, and starts the microphone app's
//! command line for its filter's settings (see `voice`). On the session
//! bus it asks only the user's systemd, to restart the sound service, and
//! the media players of Programs (see `mpris`).
//!
//! This file sets up the translations and the application, and holds what
//! every page uses: the error dialogs, announcements, file dialogs and the
//! About dialog.
//!
//! Modules:
//!
//! - `window`: the sidebar, the pages beside it and their actions, and how
//!   BigSound's state and PipeWire's graph reach them;
//! - `client`: BigSound's state read, followed and changed, the writes
//!   queued, and the status page;
//! - `command_lines`: the lines a command of the microphone app prints
//!   while it runs, read as they arrive;
//! - `voice`: Voice's writes, run in order off the main loop, and the
//!   choices per stream the window removes when it closes;
//! - `home`: Home, the page the window opens on: how the sound is, with
//!   its fix, and the cards of the output and the microphone in use;
//! - `meter`, `spectrum`, `analyzer`: the level meter every page draws a
//!   sound's level with, and Listen's spectrum and the analyzer under
//!   "Details" on Listen and Speak;
//! - `device_head`, `volume_line`: the device in use with its device menu, and its
//!   volume, on the cards of Home, Listen and Speak;
//! - `hero`: Listen's first card, where and how loud the sound plays;
//! - `speak`: Speak, the microphone in use, the card that cleans the voice,
//!   Voice sound and More options;
//! - `silence`, `hearing`: why there is no sound, read from the graph, and
//!   its fix; "Test the sound" and "Did you hear the sound?";
//! - `processing`, `running`, `advanced`, `controls`, `targets`,
//!   `presets`: the rest of Listen and its subpages, what processing does now,
//!   its advanced settings and equalizer, the sliders and switches of the
//!   chain, the optimizations offered, and saving, importing and exporting
//!   presets;
//! - `head_models`, `angle`: in the advanced settings' depth group, the
//!   head model row with loading a SOFA file, and Speaker angle and Speaker height, the
//!   angle of the virtual speakers;
//! - `audio`, `mixer`, `naming`, `choices`: the PipeWire graph on the main
//!   loop, the mixer strip every volume is drawn with, how devices read,
//!   and dropdowns whose choices can be unavailable;
//! - `scale`: every slider, which leaves the mouse wheel to the page
//!   unless it has the focus;
//! - `programs`, `mpris`: Programs and what media players say they play;
//! - `devices`, `cards`: Sound outputs and Microphones, and Devices;
//! - `desktop_app`: a program installed on the system, found by its desktop
//!   entry and started, as the desktop's Bluetooth settings are;
//! - `report`: the diagnostic report of the main menu, `bigsound doctor`
//!   said in plain words with its fixes, its text behind an expander to
//!   copy;
//! - `assistant`: "Copy for an AI assistant", the text about this
//!   computer's sound that a person pastes into an AI site.
use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, textdomain};
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::ops::ControlFlow;
use std::rc::Rc;

mod advanced;
mod analyzer;
mod angle;
mod assistant;
mod audio;
mod cards;
mod choices;
mod client;
mod command_lines;
mod controls;
mod desktop_app;
mod device_head;
mod devices;
mod head_models;
mod hearing;
mod hero;
mod home;
mod meter;
mod mixer;
mod mpris;
mod naming;
mod presets;
mod processing;
mod programs;
mod report;
mod running;
mod silence;
mod speak;
mod targets;
mod voice;
mod volume_line;
mod window;

const APP_ID: &str = "com.bigcommunity.BigSound";
/// The command-line option that opens the window on Speak.
const INPUT_OPTION: &str = "input";
const TEXT_DOMAIN: &str = "bigsound";

/// Set up gettext so every `gettext("...")` lookup resolves against the
/// installed `bigsound.mo` that [`bigsound_core::catalog::catalog_dir`]
/// finds. English literals in the source are the msgids; translations live
/// in `crates/gtk-app/po/`.
fn init_i18n() {
    let _ = textdomain(TEXT_DOMAIN);
    let _ = bindtextdomain(
        TEXT_DOMAIN,
        bigsound_core::catalog::catalog_dir(TEXT_DOMAIN),
    );
    let _ = bind_textdomain_codeset(TEXT_DOMAIN, "UTF-8");
}

/// Shorthand for `gettext` to keep call sites compact. The empty string
/// stays empty: gettext would answer it with the catalog's header.
fn tr(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        gettext(s)
    }
}

/// Marks a literal that [`tr`] translates later, so `xgettext --keyword=n`
/// finds it in a constant table.
const fn n(s: &'static str) -> &'static str {
    s
}

/// Why a change did not happen, in the person's words where they can act
/// on it; else BigSound's own sentence, or the bus's without the D-Bus
/// error's name.
fn cause(error: &client::Failure) -> String {
    use bigsound_core::Error;
    match error {
        client::Failure::State(Error::NoDevice) => tr(
            "No sound card or Bluetooth device is in use: the system output is something else, so nothing changed.",
        ),
        client::Failure::State(Error::NotLoaded) => tr(
            "The sound service is not running BigSound's configuration, so nothing changed. Restart the sound service to load it.",
        ),
        client::Failure::State(Error::Newer { path, .. }) => tr(
            "{file} was saved by a newer BigSound, which this one does not change, so nothing changed.",
        )
        .replace("{file}", &path.display().to_string()),
        client::Failure::State(Error::Busy { waited, .. }) => tr(
            "Another program has been changing BigSound's settings for {seconds} seconds, so nothing changed. Try again.",
        )
        .replace("{seconds}", &waited.as_secs().to_string()),
        client::Failure::State(Error::Unpublished(_)) => {
            tr("The change is saved, but the microphones do not follow it yet.")
        }
        client::Failure::State(Error::Failed(said)) => failed_cause(said),
        client::Failure::State(error) => error.to_string(),
        client::Failure::Bus(error) => bus_cause(error),
        client::Failure::Restart(word) => word.clone(),
    }
}

/// Why a change failed, `said` in English by BigSound's files or the
/// microphone app's command line, as the person can act on it: each cause
/// they can fix in a sentence of theirs, a damaged file by its name alone.
/// The command line's other words go to the log, never its arguments or
/// paths to the alert.
fn failed_cause(said: &str) -> String {
    let unavailable = speak::voice_print::unavailable_line;
    if said.contains("voxlock-not-installed") {
        unavailable(&tr("Not installed"))
    } else if said.contains("voxlock-not-realtime") {
        unavailable(&tr(
            "This computer cannot use this without delaying the sound",
        ))
    } else if said.contains("voxlock-no-voice") {
        unavailable(&tr("No voice is recorded"))
    } else if let Some(damaged) = damaged_file(said) {
        damaged
    } else if said.starts_with(bigsound_core::tool::MICROPHONE_CLI) {
        eprintln!("bigsound-app: {said}");
        tr("The microphone app refused the change.")
    } else {
        said.to_owned()
    }
}

/// Why the microphone app's settings, its chains or its levelings could not
/// be read, `said` in English by the files' reader or the command line: a
/// damaged file by its name alone, anything else without its words, which
/// hold the command line and home paths.
pub(crate) fn unread_cause(said: &str) -> String {
    damaged_file(said).unwrap_or_else(|| tr("Could not read the settings."))
}

/// The sentence for a file the strict reader refused, as `said` names it
/// (core's state_files and the microphone app's config end their error so).
pub(crate) fn damaged_file(said: &str) -> Option<String> {
    const DAMAGED: &str = " cannot be read (";
    const DAMAGED_END: &str = "so nothing was changed: fix the file or move it away";
    let at = said.find(DAMAGED).filter(|_| said.ends_with(DAMAGED_END))?;
    let file = said[..at].rsplit('/').next().unwrap_or_default();
    Some(
        tr("{file} cannot be read, so nothing changed: fix the file or move it away.")
            .replace("{file}", file),
    )
}

/// What a D-Bus error says without the error's name: for a refusal, the
/// service's own sentence.
fn bus_cause(error: &zbus::Error) -> String {
    use zbus::DBusError;
    match error {
        zbus::Error::FDO(error) => match error.as_ref() {
            zbus::fdo::Error::ZBus(error) => bus_cause(error),
            error => error
                .description()
                .filter(|text| !text.is_empty())
                .map_or_else(|| error.to_string(), str::to_owned),
        },
        zbus::Error::MethodError(_, Some(detail), _) => detail.clone(),
        error => error.to_string(),
    }
}

/// An alert over `widget` titled `title`: `body`, then `detail` as text the
/// person can select and copy into a report. The caller adds the responses.
fn error_alert(
    widget: &impl IsA<gtk::Widget>,
    title: &str,
    body: Option<&str>,
    detail: &str,
) -> big_gtk_kit::alert::Alert {
    let alert = big_gtk_kit::alert::Alert::new(Some(widget), Some(title), body);
    let label = gtk::Label::builder()
        .label(detail)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .selectable(true)
        .build();
    // A focused label selects all its text, and the dialog passes the focus
    // through it on the way to its responses: the text stays selected only
    // while the label has the focus.
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave(|focus| {
        if let Some(label) = focus.widget().and_downcast::<gtk::Label>() {
            label.select_region(0, 0);
        }
    });
    label.add_controller(focus);
    alert.set_extra_child(Some(&label));
    alert
}

/// Say that the action `title` names failed, and why: `detail`.
fn show_error(widget: &impl IsA<gtk::Widget>, title: &str, detail: &str) {
    let alert = error_alert(widget, title, None, detail);
    alert.add_response("close", &tr("Close"));
    alert.set_close_response("close");
    alert.present();
}

/// Say that the file the person chose was refused: `title` names the
/// action, `body` the file and what is wrong with it, `detail` the reason
/// to copy. "Choose another" calls `again`; closing gives the focus back to
/// `opener`.
fn refuse_file(
    opener: &gtk::Widget,
    title: &str,
    body: &str,
    detail: &str,
    again: impl FnOnce() + 'static,
) {
    let alert = error_alert(opener, title, Some(body), detail);
    alert.add_response("close", &tr("Close"));
    alert.add_response("again", &tr("Choose another"));
    alert.set_response_appearance("again", adw::ResponseAppearance::Suggested);
    alert.set_default_response(Some("again"));
    alert.set_close_response("close");
    let opener = opener.downgrade();
    alert.choose(move |response| {
        if response == "again" {
            again();
        } else if let Some(opener) = opener.upgrade() {
            opener.grab_focus();
        }
    });
}

/// Say `text` to a screen reader: the outcome of an action that changes
/// nothing in sight. Orca speaks it only from the widget with the focus.
fn announce(widget: &impl IsA<gtk::Widget>, text: &str) {
    widget
        .upcast_ref::<gtk::Widget>()
        .announce(text, gtk::AccessibleAnnouncementPriority::Medium);
}

/// Start the microphone app's command line beside this program with
/// `args`, its pipes as `flags` ask; the caller waits for it.
fn microphone_cli(args: &[&str], flags: gio::SubprocessFlags) -> Result<gio::Subprocess, String> {
    let program = bigsound_core::tool::beside(bigsound_core::tool::MICROPHONE_CLI)
        .map_err(|error| error.to_string())?;
    let mut argv: Vec<&std::ffi::OsStr> = vec![program.as_os_str()];
    argv.extend(args.iter().map(std::ffi::OsStr::new));
    gio::Subprocess::newv(&argv, flags).map_err(|error| error.message().to_owned())
}

/// `request`, opening in Downloads, where a preset or a SOFA file from
/// elsewhere usually lands.
fn from_downloads(
    request: big_gtk_kit::file_dialog::FileRequest,
) -> big_gtk_kit::file_dialog::FileRequest {
    match glib::user_special_dir(glib::UserDirectory::Downloads).filter(|path| path.is_dir()) {
        Some(downloads) => request.starting_in(downloads),
        None => request,
    }
}

/// A 44 px tile holding a symbolic icon, as on every row that opens a page.
fn icon_tile(icon: &impl IsA<gio::Icon>) -> gtk::Image {
    gtk::Image::builder()
        .gicon(icon)
        .pixel_size(22)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// A credit: the project, what BigSound uses it for and, where it applies,
/// who made it, with the link the About dialog opens.
fn credit(project: &str, role: &str, authors: &str, link: &str) -> String {
    if authors.is_empty() {
        format!("{project}: {role} {link}")
    } else {
        format!("{project}: {role} · {authors} {link}")
    }
}

/// The projects behind the voice filters, as the packages BigSound depends
/// on name them in their NOTICE; VoxLock comes from an optional package.
fn voice_filter_credits() -> Vec<String> {
    vec![
        credit(
            "DeepFilterNet3",
            &tr("Remove noise, Light"),
            "Hendrik Schröter, Tobias Rosenkranz, Alberto N. Escalante-B., Andreas Maier",
            "https://github.com/Rikorose/DeepFilterNet",
        ),
        credit(
            "DPDFNet-2 48 kHz HR",
            &tr("Remove noise, High quality"),
            "Daniel Rika, Nino Sapir, Ido Gus (Ceva)",
            "https://github.com/ceva-ip/DPDFNet",
        ),
        credit(
            "GTCRN-AEC (LocalVQE)",
            &tr("Remove echo"),
            &tr("localai-org; GTCRN architecture by Xiaobin Rong and colleagues"),
            "https://github.com/localai-org/LocalVQE",
        ),
        credit(
            "Silero VAD 6.2.3",
            &tr("Silence when I'm not speaking"),
            "Silero Team",
            "https://github.com/snakers4/silero-vad",
        ),
        credit(
            "VoxLock",
            &tr("Only my voice, when its optional package is installed"),
            "Arbaz Siddiqui",
            "https://github.com/arbazsiddiqui/voxlock",
        ),
        credit(
            "speech-enhancement-native",
            &tr("Engines that run the models"),
            "BigLinux",
            "https://github.com/biglinux/speech-enhancement-native",
        ),
    ]
}

/// The licenses of the models and measurements the packages ship, as their
/// license files state them.
fn add_legal_sections(about: &adw::AboutDialog) {
    let either = "MIT or Apache-2.0";
    for (title, copyright, license, text) in [
        (
            "DeepFilterNet3",
            Some("© 2021 Hendrik Schröter"),
            gtk::License::Custom,
            Some(either),
        ),
        ("DPDFNet-2", None, gtk::License::Apache20, None),
        ("LocalVQE (GTCRN-AEC)", None, gtk::License::Apache20, None),
        (
            "Silero VAD",
            Some("© 2020-present Silero Team"),
            gtk::License::MitX11,
            None,
        ),
        ("VoxLock", None, gtk::License::Apache20, None),
        (
            "speech-enhancement-native",
            Some("© 2026 BigLinux"),
            gtk::License::Custom,
            Some(either),
        ),
        (
            "SADIE II",
            Some("© 2018 University of York"),
            gtk::License::Apache20,
            None,
        ),
    ] {
        about.add_legal_section(title, copyright, license, text);
    }
}

/// The standard libadwaita About dialog, built once per window and
/// presented again: each build leaves memory behind. Contents declared
/// here travel with the binary so the dialog matches the version the user
/// is actually running, regardless of how the package was assembled.
fn about_dialog() -> adw::AboutDialog {
    let comments = [
        tr(
            "System-wide audio processing for BigCommunity. A Rust DSP chain runs inside the output device in use: bass and treble harmonics, stereo width, depth for speakers and headphones, a six-band equalizer and a peak limiter, tuned for laptop speakers, headphones, Bluetooth, TV and desktop speakers. It also cleans the voices of the programs you choose.",
        ),
        tr(
            "The voice cleaning uses models created and published by the projects in the credits. Thank you to those who made them.",
        ),
    ];

    let about = adw::AboutDialog::builder()
        .application_name("BigSound")
        .application_icon("com.bigcommunity.BigSound")
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("BigCommunity Team")
        .copyright("© 2026 BigCommunity Team")
        .license_type(gtk::License::Gpl30)
        .website("https://communitybig.org")
        .issue_url("https://github.com/big-comm/bigsound/issues")
        .comments(comments.join("\n\n"))
        .build();

    // Credit sections appear in insertion order; translation is listed last.
    let filters = voice_filter_credits();
    let filters: Vec<&str> = filters.iter().map(String::as_str).collect();
    about.add_credit_section(Some(&tr("Voice filters")), &filters);
    about.add_credit_section(
        Some(&tr("Enveloping sound")),
        &[&credit(
            "SADIE II",
            &tr("Head measurements"),
            "AudioLab, University of York",
            "https://www.york.ac.uk/sadie-project/database.html",
        )],
    );
    let technique = |authors: &str, role: String| format!("{authors}: {role}");
    about.add_credit_section(
        Some(&tr("Sound processing techniques (DSP)")),
        &[
            &technique(
                "Aarts/Larsen",
                tr("Psychoacoustic bass synthesis (BigBass)"),
            ),
            &technique("Aphex / BBE", tr("Exciter topology (BigClarity)")),
            &technique("Benjamin Bauer (1961)", tr("Stereo crossfeed (BigCross)")),
            &technique(
                "Robert Bristow-Johnson",
                tr("RBJ biquad cookbook (all filters)"),
            ),
        ],
    );
    about.add_credit_section(
        Some(&tr("Built on")),
        &[
            &credit(
                "PipeWire, WirePlumber",
                &tr("Sound server"),
                "",
                "https://pipewire.org",
            ),
            &credit(
                "libmysofa",
                &tr("Head measurements (SOFA)"),
                "",
                "https://github.com/hoene/libmysofa",
            ),
            &credit("FFTW", &tr("Transforms"), "", "https://www.fftw.org"),
            "GTK 4, libadwaita https://gtk.org",
            "zbus https://github.com/dbus2/zbus",
            "Rust https://www.rust-lang.org",
        ],
    );
    // Translator credits added as a regular section so it doesn't get
    // pinned to the top of the Credits page by libadwaita's special
    // handling of `set_translator_credits`. Empty single-line section.
    about.add_credit_section(Some(&tr("Translation")), &["BigCommunity Team"]);
    add_legal_sections(&about);
    about
}

fn main() -> glib::ExitCode {
    init_i18n();
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.add_main_option(
        INPUT_OPTION,
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &tr("Open on the Speak page"),
        None,
    );
    let on_input = Rc::new(Cell::new(false));
    let opening = on_input.clone();
    app.connect_handle_local_options(move |app, options| {
        if !options.contains(INPUT_OPTION) {
            return ControlFlow::Continue(());
        }
        // A registration that fails here fails again in `run`, which says why.
        if app.register(gio::Cancellable::NONE).is_ok() && app.is_remote() {
            app.activate();
            app.activate_action("input-view", None);
            return ControlFlow::Break(glib::ExitCode::SUCCESS);
        }
        opening.set(true);
        ControlFlow::Continue(())
    });
    app.connect_startup(|_| {
        big_gtk_kit::install();
        big_gtk_kit::css::install(
            include_str!("style.css"),
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            window::build_window(app, on_input.take());
        }
    });
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cause_drops_the_error_name() {
        let refused = zbus::Error::FDO(Box::new(zbus::fdo::Error::InvalidArgs(
            "not a BigSound profile: the file is not UTF-8 text".into(),
        )));
        assert_eq!(
            cause(&refused.into()),
            "not a BigSound profile: the file is not UTF-8 text"
        );
        let failed = zbus::Error::FDO(Box::new(zbus::fdo::Error::ZBus(zbus::Error::Failure(
            "no reply".into(),
        ))));
        assert_eq!(cause(&failed.into()), "no reply");
    }

    /// The command line's failures as the microphone app and the files'
    /// strict readers word them (biglinux-microphone's voice_print.rs and
    /// config.rs, core's state_files.rs): never its arguments or a home path.
    #[test]
    fn cause_words_the_microphone_app() {
        let failed = |said: &str| {
            cause(&client::Failure::State(bigsound_core::Error::Failed(
                said.into(),
            )))
        };
        let set = "biglinux-microphone-cli microphone set alsa_input.pci::analog-input-mic";
        assert_eq!(
            failed(&format!("{set} only-my-voice on: error: voxlock-no-voice")),
            "Only my voice: No voice is recorded."
        );
        assert_eq!(
            failed(&format!(
                "{set} denoiser off: error: /home/ana/.config/bigsound/microphone-chains.json cannot be read \
                 (invalid type: string, expected a map), so nothing was changed: fix the file or move it away"
            )),
            "microphone-chains.json cannot be read, so nothing changed: fix the file or move it away."
        );
        assert_eq!(
            failed(
                "biglinux-microphone-cli render: error: /home/ana/.config/biglinux-microphone/settings.json \
                 cannot be read (EOF while parsing a value at line 1 column 7), so nothing was changed: \
                 fix the file or move it away"
            ),
            "settings.json cannot be read, so nothing changed: fix the file or move it away."
        );
        assert_eq!(
            failed(&format!("{set} denoiser off: error: something new")),
            "The microphone app refused the change."
        );
        assert_eq!(
            failed("writing a file: no space"),
            "writing a file: no space"
        );
    }
}
