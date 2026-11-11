//! BigSound GTK4 + libadwaita frontend.
//!
//! Main and advanced views for the audio chain, and a status page
//! until the daemon answers. The window opens at
//! once; D-Bus calls are async on the main context, writes are serialized
//! and slider bursts coalesced.

use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, textdomain};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

mod client;
mod daemon;
use client::{send, Client, Notice, Ui};
use daemon::{Command, State};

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
    if let Some(window) = widget
        .root()
        .and_then(|root| root.downcast::<gtk::Window>().ok())
    {
        let dialog =
            adw::MessageDialog::new(Some(&window), Some(&tr("Audio update failed")), Some(error));
        dialog.add_response("close", &tr("Close"));
        dialog.set_close_response("close");
        dialog.present();
    }
}

/// Spec for one slider row. `title` and `subtitle` are translatable strings
/// owned at runtime (gettext returns String) so locale changes apply
/// without recompiling. `param` is the canonical D-Bus parameter name and
/// stays English — it's an identifier, not a label.
#[derive(Clone)]
struct SliderSpec {
    title: String,
    subtitle: String,
    param: &'static str,
    min: f64,
    max: f64,
    step: f64,
    digits: i32,
    default: f64,
}

const HRTF_MODE: &str = "bighrtf:mode";

/// Names of the `bighrtf:mode` values 0, 1 and 2.
fn hrtf_modes() -> [String; 3] {
    [tr("Off"), tr("Natural"), tr("Intense")]
}

/// Controls shown as an on/off switch.
const SWITCHES: &[&str] = &["bigbass:cut_dry_lows", "bigloud:limiter"];

const BASIC_PARAMS: &[&str] = &[
    "bigbass:loudness_db",
    "bigclarity:mix",
    "bigspace:width",
    "bigloud:amount",
];

fn slider_specs() -> Vec<SliderSpec> {
    let spec = |title: &str, subtitle: &str, param, min, max, step, digits, default| SliderSpec {
        title: tr(title),
        subtitle: tr(subtitle),
        param,
        min,
        max,
        step,
        digits,
        default,
    };
    vec![
        spec(
            "Bass",
            "Bass enhancement make-up gain, in dB",
            "bigbass:loudness_db",
            -12.0,
            12.0,
            0.5,
            1,
            2.5,
        ),
        spec(
            "Bass Frequency (Hz)",
            "Frequency used to synthesise bass harmonics",
            "bigbass:target_freq",
            40.0,
            300.0,
            5.0,
            0,
            90.0,
        ),
        spec(
            "Bass Drive",
            "Nonlinear harmonic generation strength",
            "bigbass:drive",
            0.0,
            1.0,
            0.05,
            2,
            0.45,
        ),
        spec(
            "Bass Mix",
            "Amount of synthesised bass added to the original",
            "bigbass:mix",
            0.0,
            1.0,
            0.05,
            2,
            0.35,
        ),
        spec(
            "Filter Original Bass",
            "Remove lows from the original signal before adding harmonics",
            "bigbass:cut_dry_lows",
            0.0,
            1.0,
            1.0,
            0,
            0.0,
        ),
        spec(
            "Clarity",
            "Amount of treble enhancement",
            "bigclarity:mix",
            0.0,
            1.0,
            0.05,
            2,
            0.2,
        ),
        spec(
            "Clarity Frequency (Hz)",
            "Frequency region used by the treble exciter",
            "bigclarity:target_freq",
            1500.0,
            8000.0,
            100.0,
            0,
            4000.0,
        ),
        spec(
            "Clarity Drive",
            "Treble harmonic generation strength",
            "bigclarity:drive",
            0.0,
            1.0,
            0.05,
            2,
            0.3,
        ),
        spec(
            "Space",
            "1.0 is neutral; above 1.5 can alter phase in hard-panned audio",
            "bigspace:width",
            0.0,
            2.0,
            0.05,
            2,
            1.2,
        ),
        spec(
            "Bass Centre (Hz)",
            "Keep low frequencies centred in the stereo image",
            "bigspace:bass_keep_hz",
            40.0,
            400.0,
            10.0,
            0,
            150.0,
        ),
        spec(
            "Space Mix",
            "Amount of stereo processing mixed with the original",
            "bigspace:mix",
            0.0,
            1.0,
            0.05,
            2,
            1.0,
        ),
        spec(
            "Crossfeed (Headphones)",
            "Filtered channel blending for headphones; use zero on speakers",
            "bigcross:amount",
            0.0,
            1.0,
            0.05,
            2,
            0.0,
        ),
        spec(
            "Crossfeed Cutoff (Hz)",
            "Low-pass cutoff of the signal blended between channels",
            "bigcross:cutoff_hz",
            400.0,
            1500.0,
            50.0,
            0,
            700.0,
        ),
        spec(
            "Crossfeed Delay (µs)",
            "Extra delay, 0–300 µs, on top of the head-shadow filter's own delay",
            "bigcross:delay_us",
            0.0,
            300.0,
            10.0,
            0,
            53.0,
        ),
        spec(
            "Spatialization",
            "Plays stereo as two speakers in front of you; for headphones",
            HRTF_MODE,
            0.0,
            2.0,
            1.0,
            0,
            0.0,
        ),
        spec(
            "100 Hz",
            "Low shelf: gain below this frequency, in dB",
            "bigeq:low",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "300 Hz",
            "Gain around this frequency, in dB",
            "bigeq:300",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "1 kHz",
            "Gain around this frequency, in dB",
            "bigeq:1k",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "3 kHz",
            "Gain around this frequency, in dB",
            "bigeq:3k",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "6 kHz",
            "Gain around this frequency, in dB",
            "bigeq:6k",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "12 kHz",
            "High shelf: gain above this frequency, in dB",
            "bigeq:high",
            -12.0,
            12.0,
            0.5,
            1,
            0.0,
        ),
        spec(
            "Compression",
            "Higher values reduce dynamics and raise average loudness",
            "bigloud:amount",
            0.0,
            1.0,
            0.05,
            2,
            0.4,
        ),
        spec(
            "Peak Limiter",
            "Off passes the peaks unchanged, above 0 dBFS when the source has them",
            "bigloud:limiter",
            0.0,
            1.0,
            1.0,
            0,
            1.0,
        ),
        spec(
            "Output Ceiling (dB)",
            "Peak ceiling, including peaks between samples (4× true-peak detection)",
            "bigloud:ceiling_db",
            -12.0,
            0.0,
            0.1,
            1,
            -1.0,
        ),
        spec(
            "Limiter Release",
            "Time to recover after a peak: shorter sounds denser and louder, longer sounds cleaner",
            "bigloud:release_ms",
            5.0,
            200.0,
            1.0,
            0,
            10.0,
        ),
        spec(
            "Compression Mix",
            "Amount of compressed audio mixed with the original",
            "bigloud:mix",
            0.0,
            1.0,
            0.05,
            2,
            1.0,
        ),
    ]
}

/// Build and present the standard libadwaita About window. Contents
/// declared here travel with the binary so the dialog matches the
/// version the user is actually running, regardless of how the package
/// was assembled.
fn show_about_window(parent: &impl IsA<gtk::Window>) {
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

    let about = adw::AboutWindow::builder()
        .transient_for(parent)
        .modal(true)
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

    about.present();
}

#[derive(Clone)]
enum Control {
    Scale(gtk::Scale),
    Switch(gtk::Switch),
    Choice(adw::ComboRow),
}

type Controls = Rc<RefCell<Vec<(Control, SliderSpec)>>>;

fn build_control_row(
    spec: &SliderSpec,
    dispatch: &Weak<Client>,
    controls: &Controls,
    programmatic: &Rc<Cell<bool>>,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&spec.title)
        .subtitle(&spec.subtitle)
        .build();
    if spec.param == HRTF_MODE {
        let modes = hrtf_modes();
        let names: Vec<&str> = modes.iter().map(String::as_str).collect();
        let choice = adw::ComboRow::builder()
            .title(&spec.title)
            .subtitle(&spec.subtitle)
            .model(&gtk::StringList::new(&names))
            .build();
        choice.set_subtitle_lines(2);
        let client = dispatch.clone();
        let updating = programmatic.clone();
        choice.connect_selected_notify(move |choice| {
            if !updating.get() && choice.selected() < 3 {
                send(
                    &client,
                    choice,
                    Command::Set(HRTF_MODE, choice.selected().into()),
                );
            }
        });
        controls
            .borrow_mut()
            .push((Control::Choice(choice.clone()), spec.clone()));
        return choice.upcast();
    }
    row.set_title_lines(1);
    row.set_subtitle_lines(2);
    if SWITCHES.contains(&spec.param) {
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        switch.set_tooltip_text(Some(&spec.title));
        switch.update_property(&[gtk::accessible::Property::Label(&spec.title)]);
        let client = dispatch.clone();
        let updating = programmatic.clone();
        let param = spec.param;
        switch.connect_active_notify(move |switch| {
            if !updating.get() {
                send(
                    &client,
                    switch,
                    Command::Set(param, if switch.is_active() { 1.0 } else { 0.0 }),
                );
            }
        });
        controls
            .borrow_mut()
            .push((Control::Switch(switch.clone()), spec.clone()));
        row.add_suffix(&switch);
        row.set_activatable_widget(Some(&switch));
    } else {
        let scale =
            gtk::Scale::with_range(gtk::Orientation::Horizontal, spec.min, spec.max, spec.step);
        scale.set_size_request(220, -1);
        scale.set_draw_value(true);
        scale.set_value_pos(gtk::PositionType::Left);
        scale.set_digits(spec.digits);
        scale.set_valign(gtk::Align::Center);
        scale.set_tooltip_text(Some(&spec.title));
        scale.update_property(&[gtk::accessible::Property::Label(&spec.title)]);
        scale.set_value(spec.default);
        if spec.min == 0.0 && spec.max == 1.0 {
            scale.set_format_value_func(|_, value| format!("{:.0}%", value * 100.0));
        } else if spec.param == "bigspace:width" {
            scale.set_format_value_func(|_, value| format!("{}×", factor_text(value)));
        } else if spec.param.starts_with("bigeq:") {
            scale.set_format_value_func(|_, value| decibel_text(value));
        } else if spec.param == "bigloud:release_ms" {
            scale.set_format_value_func(|_, value| format!("{value:.0} ms"));
        }
        let client = dispatch.clone();
        let updating = programmatic.clone();
        let param = spec.param;
        scale.connect_value_changed(move |scale| {
            if !updating.get() {
                send(&client, scale, Command::Set(param, scale.value()));
            }
        });
        controls
            .borrow_mut()
            .push((Control::Scale(scale.clone()), spec.clone()));
        row.add_suffix(&scale);
    }
    row
}

fn profile_summary(name: &str) -> String {
    tr(match name {
        "BigSound" => "Balanced enhancement for everyday listening.",
        "Studio Reference" => "Minimal processing for reference listening.",
        "Audiophile" => "Restrained enhancement and gentle headphone crossfeed.",
        "Atmos / Cinema" => "Stereo cinema preset with bass and spatial processing.",
        "Headphones - Cinema" => "Cinema preset for headphones with HRTF spatialization.",
        "Gaming" => "Stereo processing for games; compare positional cues.",
        "Voice / Podcast" => "Vocal clarity and compression for dialogue.",
        "Bass Heavy" => "Strong bass harmonics and compression.",
        "Late Night" => "Reduced bass and steadier dialogue for quiet listening.",
        "Live / Concert" => "Wider stereo and gentle enhancement for live recordings.",
        "Punchy" | "Laptop Speaker" => "Strong enhancement for small speakers.",
        "Headphones" => "HRTF spatialization and a headphone equalizer, without compression.",
        "Bluetooth" => "Bass and treble enhancement for Bluetooth outputs.",
        "HDMI / TV" => "Conservative settings for TV and display speakers.",
        _ => "Custom listening profile.",
    })
}

fn profile_icon(name: &str) -> &'static str {
    match name {
        "Headphones" | "Headphones - Cinema" | "Audiophile" => "audio-headphones-symbolic",
        "Bluetooth" => "bluetooth-active-symbolic",
        "HDMI / TV" | "Atmos / Cinema" => "video-display-symbolic",
        "Gaming" => "applications-games-symbolic",
        "Voice / Podcast" => "audio-input-microphone-symbolic",
        _ => "audio-speakers-symbolic",
    }
}

const SUMMARY: &[(&str, &str, f64)] = &[
    ("Bass Mix", "bigbass:mix", 1.0),
    ("Clarity", "bigclarity:mix", 1.0),
    ("Space", "bigspace:width", 2.0),
    ("Crossfeed", "bigcross:amount", 1.0),
    ("Spatialization", HRTF_MODE, 2.0),
    ("Compression", "bigloud:amount", 1.0),
];

fn fraction(value: f64, maximum: f64) -> f64 {
    if value.is_finite() && maximum.is_finite() && maximum > 0.0 {
        (value / maximum).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn factor_text(value: f64) -> String {
    format!("{value:.2}").replace('.', &gettextrs::pgettext("decimal separator", "."))
}

fn decibel_text(value: f64) -> String {
    let text = if value.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("{value:+.1} dB")
    };
    text.replace('.', &gettextrs::pgettext("decimal separator", "."))
}

fn build_window(app: &adw::Application) {
    let names = Rc::new(RefCell::new(Vec::<String>::new()));
    let profile = Rc::new(RefCell::new(String::new()));
    let updating = Rc::new(Cell::new(false));
    let controls: Controls = Rc::new(RefCell::new(Vec::new()));
    let client = Client::new();
    let dispatch = Rc::downgrade(&client);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("BigSound")
        .icon_name(APP_ID)
        .default_width(760)
        .default_height(780)
        .build();
    let main_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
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
    let stack = adw::ViewStack::new();
    stack.set_vexpand(true);
    let mut view_actions = Vec::new();
    for (name, view, accelerator) in [
        ("main-view", "main", "<Primary>1"),
        ("advanced-view", "advanced", "<Primary>2"),
    ] {
        let action = gtk::gio::SimpleAction::new(name, None);
        let weak = stack.downgrade();
        action.connect_activate(move |_, _| {
            if let Some(stack) = weak.upgrade() {
                stack.set_visible_child_name(view);
            }
        });
        app.add_action(&action);
        app.set_accels_for_action(&format!("app.{name}"), &[accelerator]);
        view_actions.push(action);
    }
    let header = adw::HeaderBar::new();
    let icon = gtk::Image::from_icon_name(APP_ID);
    icon.set_pixel_size(28);
    icon.set_tooltip_text(Some("BigSound"));
    header.pack_start(&icon);
    let reset = gtk::Button::from_icon_name("view-refresh-symbolic");
    reset.set_tooltip_text(Some(&tr("Restore selected profile")));
    reset.update_property(&[gtk::accessible::Property::Label(&tr(
        "Restore selected profile",
    ))]);
    {
        let client = dispatch.clone();
        let profile = profile.clone();
        reset.connect_clicked(move |button| {
            send(&client, button, Command::Profile(profile.borrow().clone()))
        });
    }
    header.pack_start(&reset);
    let about = gtk::Button::from_icon_name("help-about-symbolic");
    about.set_tooltip_text(Some(&tr("About BigSound")));
    let weak = window.downgrade();
    about.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            show_about_window(&window);
        }
    });
    header.pack_end(&about);
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    header.set_title_widget(Some(&switcher));
    main_box.append(&header);

    let main = adw::PreferencesPage::new();
    let profiles = adw::PreferencesGroup::builder()
        .title(tr("Listening profile"))
        .build();
    let row = adw::ActionRow::builder().title(tr("Profile")).build();
    row.set_subtitle_lines(3);
    let profile_image = gtk::Image::from_icon_name("audio-speakers-symbolic");
    row.add_prefix(&profile_image);
    let dropdown = gtk::DropDown::from_strings(&[]);
    dropdown.set_valign(gtk::Align::Center);
    dropdown.update_property(&[gtk::accessible::Property::Label(&tr("Profile"))]);
    row.add_suffix(&dropdown);
    row.set_activatable_widget(Some(&dropdown));
    {
        let client = dispatch.clone();
        let updating = updating.clone();
        let names = names.clone();
        dropdown.connect_selected_notify(move |dd| {
            if !updating.get() {
                if let Some(name) = names.borrow().get(dd.selected() as usize) {
                    send(&client, dd, Command::Profile(name.clone()));
                }
            }
        });
    }
    profiles.add(&row);
    main.add(&profiles);

    let routing = adw::PreferencesGroup::new();
    routing.set_description(Some(&tr(
        "BigSound processes the speakers or headphones chosen in the system sound menu.",
    )));
    let power = adw::SwitchRow::builder()
        .title(tr("Process system audio"))
        .build();
    {
        let client = dispatch.clone();
        let updating = updating.clone();
        power.connect_active_notify(move |row| {
            if !updating.get() {
                send(&client, row, Command::Enabled(row.is_active()));
            }
        });
    }
    routing.add(&power);
    // Read-only: the system sound menu chooses the device.
    let device = adw::ActionRow::new();
    device.set_use_markup(false);
    device.set_subtitle_lines(3);
    device.add_prefix(&gtk::Image::from_icon_name("audio-speakers-symbolic"));
    routing.add(&device);
    main.add(&routing);

    let summary_group = adw::PreferencesGroup::builder()
        .title(tr("Control overview"))
        .description(tr(
            "Current control values; this does not measure the playing audio.",
        ))
        .build();
    let summary_box = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    summary_box.set_homogeneous(true);
    summary_box.set_margin_top(8);
    summary_box.set_margin_bottom(8);
    let mut bars = Vec::new();
    for (title, _, _) in SUMMARY {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 7);
        let label = gtk::Label::new(Some(&tr(title)));
        label.add_css_class("caption");
        let value = gtk::Label::new(None);
        value.add_css_class("heading");
        let bar = gtk::ProgressBar::new();
        bar.update_property(&[gtk::accessible::Property::Label(&tr(title))]);
        column.append(&label);
        column.append(&value);
        column.append(&bar);
        summary_box.append(&column);
        bars.push((value, bar));
    }
    summary_group.add(&summary_box);
    main.add(&summary_group);

    let basic = adw::PreferencesGroup::builder()
        .title(tr("Quick adjustments"))
        .build();
    let specs = slider_specs();
    for spec in specs.iter().filter(|s| BASIC_PARAMS.contains(&s.param)) {
        let mut basic_spec = spec.clone();
        if spec.param == "bigspace:width" {
            basic_spec.subtitle =
                tr("Stereo width; 1.0 keeps the original image. Increase carefully.");
        }
        basic.add(&build_control_row(
            &basic_spec,
            &dispatch,
            &controls,
            &updating,
        ));
    }
    main.add(&basic);
    stack.add_titled_with_icon(&main, Some("main"), &tr("Main"), "audio-speakers-symbolic");

    let advanced = adw::PreferencesPage::new();
    let context = adw::PreferencesGroup::builder()
        .title(tr("Advanced settings"))
        .build();
    advanced.add(&context);
    for (prefix, title) in [
        ("bigbass:", "Bass synthesis"),
        ("bigclarity:", "Treble exciter"),
        ("bigspace:", "Stereo image"),
        ("bigcross:", "Headphone crossfeed"),
        ("bighrtf:", "Headphone spatialization"),
        ("bigeq:", "Equalizer"),
        ("bigloud:", "Dynamics and output"),
    ] {
        let group = adw::PreferencesGroup::builder().title(tr(title)).build();
        for spec in specs.iter().filter(|s| s.param.starts_with(prefix)) {
            group.add(&build_control_row(spec, &dispatch, &controls, &updating));
        }
        advanced.add(&group);
    }
    stack.add_titled_with_icon(
        &advanced,
        Some("advanced"),
        &tr("Advanced"),
        "preferences-system-symbolic",
    );
    stack.set_visible_child_name("main");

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

    let pages = gtk::Stack::new();
    pages.set_vexpand(true);
    pages.add_named(&stack, Some("controls"));
    pages.add_named(&status, Some("status"));
    main_box.append(&pages);
    window.set_content(Some(&main_box));

    let sync = Box::new({
        let updating = updating.clone();
        let controls = controls.clone();
        let names = names.clone();
        let dropdown = dropdown.clone();
        let power = power.clone();
        let reset = reset.clone();
        move |state: &State| {
            updating.set(true);
            let active = if state.profile.is_empty() {
                "BigSound"
            } else {
                state.profile.as_str()
            };
            *profile.borrow_mut() = active.to_string();
            power.set_active(state.enabled);
            if *names.borrow() != state.profiles {
                let display: Vec<String> = state.profiles.iter().map(|s| tr(s)).collect();
                let references: Vec<&str> = display.iter().map(String::as_str).collect();
                dropdown.set_model(Some(&gtk::StringList::new(&references)));
                *names.borrow_mut() = state.profiles.clone();
            }
            let summary = profile_summary(active);
            if state.profile_modified {
                row.set_subtitle(&format!(
                    "{summary}\n{}",
                    tr("Adjusted: some controls differ from this profile.")
                ));
            } else {
                row.set_subtitle(&summary);
            }
            // Restoring an unchanged profile would do nothing.
            reset.set_sensitive(state.profile_modified);
            profile_image.set_icon_name(Some(profile_icon(active)));
            if let Some(index) = names.borrow().iter().position(|name| name == active) {
                row.set_title(&tr("Profile"));
                dropdown.set_selected(index as u32);
            } else {
                row.set_use_markup(false);
                row.set_title(active);
                dropdown.set_selected(gtk::INVALID_LIST_POSITION);
            }
            let description = if state.profile_modified {
                tr("Active profile: {profile}, adjusted. Changes are applied live.")
            } else {
                tr("Active profile: {profile}. Changes are applied live.")
            };
            context.set_description(Some(&description.replace("{profile}", &tr(active))));
            let (title, subtitle) = if state.device.is_empty() {
                (
                    tr("No device to process"),
                    tr("The system output is not a sound card or Bluetooth device. Choose one in the system sound menu."),
                )
            } else if state.enabled {
                let held = state.parameters.get("bigloud:ceiling_db") != Some(&state.ceiling_db)
                    || state
                        .parameters
                        .get("bigloud:limiter")
                        .is_some_and(|&on| on < 0.5)
                        && state.limiter;
                let mut lines = Vec::new();
                if !state.faults.is_empty() {
                    lines.push(tr("A BigSound module failed and lets the audio through unprocessed. Turn processing off and on to reload it."));
                }
                if held {
                    lines.push(
                        tr("Limiter held at {ceiling} on this Bluetooth device: its codecs clip above it.")
                            .replace("{ceiling}", &decibel_text(state.ceiling_db)),
                    );
                }
                if lines.is_empty() {
                    lines.push(tr("Change the device in the system sound menu."));
                }
                let subtitle = lines.join("\n");
                (
                    tr("Processing on: {device}").replace("{device}", &state.device_description),
                    subtitle,
                )
            } else {
                (
                    tr("Playing on: {device}").replace("{device}", &state.device_description),
                    tr("Without processing."),
                )
            };
            device.set_title(&title);
            device.set_subtitle(&subtitle);
            for (widget, spec) in controls.borrow().iter() {
                if let Some(value) = state.parameters.get(spec.param) {
                    match widget {
                        Control::Scale(scale) => scale.set_value(*value),
                        Control::Switch(switch) => switch.set_active(*value > 0.5),
                        Control::Choice(choice) => choice.set_selected(*value as u32),
                    }
                }
            }
            for ((title, param, maximum), (label, bar)) in SUMMARY.iter().zip(bars.iter()) {
                if let Some(value) = state.parameters.get(*param) {
                    let formatted = if *param == "bigspace:width" {
                        format!("{}×", factor_text(*value))
                    } else if *param == HRTF_MODE {
                        hrtf_modes()
                            .get(*value as usize)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        format!("{:.0}%", value * 100.0)
                    };
                    label.set_text(&formatted);
                    bar.set_fraction(fraction(*value, *maximum));
                    bar.set_tooltip_text(Some(&format!("{}: {}", tr(title), formatted)));
                }
            }
            updating.set(false);
        }
    });
    let ui = Ui {
        window: window.clone(),
        pages,
        status,
        spinner,
        command,
        header_controls: vec![reset.upcast(), switcher.upcast()],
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
        let specs = slider_specs();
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

    #[test]
    fn overview_uses_control_units_and_rejects_invalid_numbers() {
        assert_eq!(fraction(0.2, 1.0), 0.2);
        assert_eq!(fraction(1.2, 2.0), 0.6);
        assert_eq!(fraction(-1.0, 1.0), 0.0);
        assert_eq!(fraction(4.0, 2.0), 1.0);
        assert_eq!(fraction(f64::NAN, 1.0), 0.0);
        assert_eq!(fraction(f64::INFINITY, 1.0), 0.0);
        assert_eq!(fraction(1.0, 0.0), 0.0);
    }
}
