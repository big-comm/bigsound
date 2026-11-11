//! BigSound GTK4 + libadwaita frontend.
//!
//! One column of pages: the main page with what is processed and a row for
//! each page of settings, and a status page until the daemon answers. The
//! window opens at once; D-Bus calls are async on the main context, writes
//! are serialized and slider bursts coalesced.
use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, textdomain};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

mod client;
mod controls;
mod daemon;
mod home;
mod profiles;
mod voice;
use client::{Client, Notice, Ui};
use controls::Controls;
use daemon::State;

const APP_ID: &str = "com.bigcommunity.BigSound";
const TEXT_DOMAIN: &str = "bigsound";

/// Set up gettext so every `gettext("...")` lookup resolves against the
/// installed `bigsound.mo` for the current locale. We try the user's
/// `~/.local/share/locale` first (where `scripts/install.sh` puts the
/// catalog) and fall back to the system path `/usr/share/locale` (where
/// the PKGBUILD installs it). English literals in the source are the
/// canonical msgid strings — translations live in `crates/gtk-app/po/`.
fn init_i18n() {
    let _ = textdomain(TEXT_DOMAIN);

    let home = std::env::var("HOME").unwrap_or_default();
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|path| std::path::Path::new(path).is_absolute())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let user_dir = format!("{data_home}/locale");
    let user_mo = format!("{user_dir}/pt_BR/LC_MESSAGES/bigsound.mo");

    if std::path::Path::new(&user_mo).exists() {
        let _ = bindtextdomain(TEXT_DOMAIN, &user_dir);
    } else {
        let _ = bindtextdomain(TEXT_DOMAIN, "/usr/share/locale");
    }
    let _ = bind_textdomain_codeset(TEXT_DOMAIN, "UTF-8");
}

/// Shorthand for `gettext` to keep call sites compact.
fn tr(s: &str) -> String {
    gettext(s)
}

/// Show failed writes in the UI instead of presenting them as successful.
fn show_bus_error(widget: &impl IsA<gtk::Widget>, error: &str) {
    let alert =
        big_gtk_kit::alert::Alert::new(Some(widget), Some(&tr("Audio update failed")), Some(error));
    alert.add_response("close", &tr("Close"));
    alert.set_close_response("close");
    alert.present();
}

/// A 44 px tile holding a symbolic icon, as on every row that opens a page.
fn icon_tile(name: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(22)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// A page of the navigation view with its own header bar, which offers the
/// way back on every page but the first.
fn navigation_page(
    tag: &str,
    title: &str,
    content: &impl IsA<gtk::Widget>,
    header: adw::HeaderBar,
) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(content));
    adw::NavigationPage::with_tag(&view, title, tag)
}

/// Build and present the standard libadwaita About window. Contents
/// declared here travel with the binary so the dialog matches the
/// version the user is actually running, regardless of how the package
/// was assembled.
fn show_about_window(parent: &impl IsA<gtk::Widget>) {
    let comments = tr(concat!(
        "System-wide audio enhancement for BigCommunity.\n\n",
        "A Rust DSP chain — BigBass (psychoacoustic bass harmonics), ",
        "BigClarity (treble exciter), BigSpace (Mid/Side widener), BigCross ",
        "(crossfeed), HRTF spatialization for headphones, BigEq (six-band ",
        "equalizer) and BigLoud (compressor + true-peak limiter) ",
        "— run by PipeWire inside the output device in use. Auto-applies a tuned ",
        "profile when you switch output device (laptop, headphones, Bluetooth, ",
        "HDMI), with built-in presets ranging from Studio Reference to ",
        "Atmos / Cinema.",
    ));

    let about = adw::AboutDialog::builder()
        .application_name("BigSound")
        .application_icon("com.bigcommunity.BigSound")
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("BigCommunity Team")
        .copyright("© 2026 BigCommunity Team")
        .license_type(gtk::License::Gpl30)
        .website("https://communitybig.org")
        .issue_url("https://github.com/big-comm/bigsound/issues")
        .comments(&comments)
        .build();

    // Credit sections appear in insertion order; translation is listed last.
    about.add_credit_section(
        Some(&tr("DSP techniques")),
        &[
            "Aarts/Larsen — psychoacoustic bass synthesis (BigBass)",
            "Aphex / BBE — exciter topology (BigClarity)",
            "Benjamin Bauer (1961) — stereo crossfeed (BigCross)",
            "Robert Bristow-Johnson — RBJ biquad cookbook (all filters)",
            "SADIE II, University of York — KU100 HRTF measurements (Apache-2.0)",
            "Linkwitz-Riley — crossover phase coherence",
        ],
    );
    about.add_credit_section(
        Some(&tr("Built on")),
        &[
            "PipeWire — modern Linux audio server",
            "GTK 4 + libadwaita — Adwaita-styled UI",
            "zbus — async D-Bus for Rust",
            "Rust",
        ],
    );
    // Translator credits added as a regular section so it doesn't get
    // pinned to the top of the Credits page by libadwaita's special
    // handling of `set_translator_credits`. Empty single-line section.
    about.add_credit_section(Some(&tr("Translation")), &["BigCommunity Team"]);

    about.present(Some(parent));
}

fn build_window(app: &adw::Application) {
    let updating = Rc::new(Cell::new(false));
    let client = Client::new();
    let dispatch = Rc::downgrade(&client);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("BigSound")
        .icon_name(APP_ID)
        .default_width(760)
        .default_height(780)
        .width_request(360)
        .height_request(294)
        .build();
    {
        let client = dispatch.clone();
        window.connect_close_request(move |window| match client.upgrade() {
            Some(client) if client.writes_pending() => {
                client.ui().closing.set(true);
                window.set_cursor_from_name(Some("wait"));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
    }

    let controls = Controls::new(dispatch.clone(), updating.clone());
    let home = home::Home::new(&controls, &dispatch, &updating);
    let profiles = profiles::ProfilePage::new(dispatch.clone(), updating.clone());
    let voice = voice::VoicePage::new(dispatch.clone(), updating.clone());

    // A button, not a menu: GTK 4.24 gives popover menu items no accessible
    // name.
    let about = gtk::Button::builder()
        .icon_name("help-about-symbolic")
        .tooltip_text(tr("About BigSound"))
        .build();
    {
        let weak = window.downgrade();
        about.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                show_about_window(&window);
            }
        });
    }
    let main_header = adw::HeaderBar::new();
    main_header.pack_end(&about);

    // The first page added is the root; the rest open from it.
    let navigation = adw::NavigationView::new();
    navigation.add(&navigation_page(
        "main",
        "BigSound",
        &home.page,
        main_header,
    ));
    let spatial = controls.page(&[
        (&tr("Headphone spatialization"), "bighrtf:"),
        (&tr("Stereo image"), "bigspace:"),
        (&tr("Headphone crossfeed"), "bigcross:"),
    ]);
    let advanced = controls.page(&[
        (&tr("Bass synthesis"), "bigbass:"),
        (&tr("Treble exciter"), "bigclarity:"),
        (&tr("Dynamics and output"), "bigloud:"),
    ]);
    for (tag, title, content) in [
        ("profile", "Profile", &profiles.page),
        ("spatial", "Spatialization", &spatial),
        ("equalizer", "Equalizer", &controls.equalizer_page()),
        ("voice", "Voice cleanup", &voice.page),
        ("advanced", "Advanced settings", &advanced),
    ] {
        navigation.add(&navigation_page(
            tag,
            &tr(title),
            content,
            adw::HeaderBar::new(),
        ));
    }

    // Ctrl+1 returns to the main page; Ctrl+2 and Ctrl+3 open the advanced
    // settings and voice cleanup from wherever the window is.
    let mut view_actions = Vec::new();
    for (name, tags, accelerator) in [
        ("main-view", &["main"][..], "<Primary>1"),
        ("advanced-view", &["main", "advanced"][..], "<Primary>2"),
        ("voice-view", &["main", "voice"][..], "<Primary>3"),
    ] {
        let action = gtk::gio::SimpleAction::new(name, None);
        let weak = navigation.downgrade();
        action.connect_activate(move |_, _| {
            if let Some(navigation) = weak.upgrade() {
                navigation.replace_with_tags(tags);
            }
        });
        app.add_action(&action);
        app.set_accels_for_action(&format!("app.{name}"), &[accelerator]);
        view_actions.push(action);
    }

    let status = adw::StatusPage::new();
    status.set_vexpand(true);
    let status_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
    status_box.set_halign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_size_request(32, 32);
    status_box.append(&spinner);
    // Selectable, so the command can be copied into a terminal.
    let command = gtk::Label::new(None);
    command.set_selectable(true);
    command.set_wrap(true);
    command.add_css_class("monospace");
    status_box.append(&command);
    status.set_child(Some(&status_box));
    let status_view = adw::ToolbarView::new();
    status_view.add_top_bar(&adw::HeaderBar::new());
    status_view.set_content(Some(&status));

    let compact = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 500sp").expect("a valid condition"),
    );
    compact.add_setter(
        &home.actions,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    big_gtk_kit::breakpoint::add(&window, compact);

    let pages = gtk::Stack::new();
    pages.add_named(&navigation, Some("controls"));
    pages.add_named(&status_view, Some("status"));
    window.set_content(Some(&pages));

    let sync = Box::new({
        let updating = updating.clone();
        move |state: &State| {
            updating.set(true);
            let active = if state.profile.is_empty() {
                "BigSound"
            } else {
                state.profile.as_str()
            };
            home.sync(state, active, &controls);
            profiles.sync(state, active);
            controls.sync(state, active);
            voice.sync(state);
            updating.set(false);
        }
    });
    let ui = Ui {
        window: window.clone(),
        pages,
        status,
        spinner,
        command,
        view_actions,
        sync,
        closing: Cell::new(false),
    };
    ui.show(Some(Notice::Connecting));
    client.attach(ui);
    window.present();
    glib::spawn_future_local(client.follow());
}

fn main() -> glib::ExitCode {
    init_i18n();
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        big_gtk_kit::install();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            build_window(app);
        }
    });
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_profiles_fit_exposed_controls() {
        let specs = controls::slider_specs();
        assert_eq!(specs.len(), 26);
        let names: std::collections::BTreeSet<_> = specs.iter().map(|s| s.param).collect();
        assert_eq!(names.len(), 26);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../daemon/data/profiles");
        let mut profiles = 0;
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let profile: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let params = profile["params"].as_object().unwrap();
            assert_eq!(params.len(), 26);
            for spec in &specs {
                let value = params[spec.param].as_f64().unwrap();
                assert!(
                    value.is_finite() && value >= spec.min && value <= spec.max,
                    "{} {}",
                    profile["name"],
                    spec.param
                );
            }
            profiles += 1;
        }
        assert_eq!(profiles, 15);
    }
}
