//! BigSound GTK4 + libadwaita frontend.
//!
//! Main and advanced views for the five-stage audio chain, and a status page
//! while the audio engine or the daemon is not ready. The window opens at
//! once; D-Bus calls are async on the main context, writes are serialized
//! and slider bursts coalesced.

use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, textdomain};
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use zbus::Proxy;

mod daemon;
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
        "A five-stage Rust DSP chain — BigBass (psychoacoustic bass synthesis), ",
        "BigClarity (treble exciter), BigSpace (Mid/Side widener), BigCross ",
        "(Bauer crossfeed for headphones) and BigLoud (compressor + limiter) ",
        "— routed through PipeWire's filter-chain. Auto-applies a tuned ",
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
    row.set_title_lines(1);
    row.set_subtitle_lines(2);
    if spec.param == "bigbass:cut_dry_lows" {
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        switch.set_tooltip_text(Some(&spec.title));
        switch.update_property(&[gtk::accessible::Property::Label(&spec.title)]);
        let client = dispatch.clone();
        let updating = programmatic.clone();
        switch.connect_active_notify(move |switch| {
            if !updating.get() {
                send(
                    &client,
                    switch,
                    Command::Set(
                        "bigbass:cut_dry_lows",
                        if switch.is_active() { 1.0 } else { 0.0 },
                    ),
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
        "Atmos / Cinema" | "Headphones - Cinema" => {
            "Stereo cinema preset with bass and spatial processing."
        }
        "Gaming" => "Stereo processing for games; compare positional cues.",
        "Voice / Podcast" => "Vocal clarity and compression for dialogue.",
        "Bass Heavy" => "Strong bass harmonics and compression.",
        "Late Night" => "Reduced bass and steadier dialogue for quiet listening.",
        "Live / Concert" => "Wider stereo and gentle enhancement for live recordings.",
        "Punchy" | "Laptop Speaker" => "Strong enhancement for small speakers.",
        "Headphones" => "Gentle enhancement with headphone crossfeed.",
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

/// Most writes waiting at once; more means the daemon has stopped answering.
const QUEUE_LIMIT: usize = 64;

/// What the window shows instead of the controls, and why.
enum Notice {
    Connecting,
    Unreachable(String),
    Starting,
    Failed(String),
    Missing(String),
    Masked,
}

impl Notice {
    /// `None` when the controls work: the engine runs and its sink exists.
    fn for_state(state: &State) -> Option<Self> {
        Some(match state.engine.as_str() {
            "running" if state.node_id != 0 => return None,
            "failed" => Notice::Failed(state.engine_detail.clone()),
            "missing" => Notice::Missing(state.engine_detail.clone()),
            "masked" => Notice::Masked,
            _ => Notice::Starting,
        })
    }
}

/// Why the engine stopped, from systemd's result.
fn engine_failure(detail: &str) -> String {
    match detail {
        "inactive" => tr("It was stopped."),
        "start-limit-hit" => tr("It failed to start several times in a row."),
        "exit-code" => tr("It exited with an error."),
        "signal" | "core-dump" => tr("It crashed."),
        "timeout" => tr("It did not start in time."),
        _ => tr("It stopped unexpectedly ({reason}).").replace("{reason}", detail),
    }
}

/// The parts of the window that follow the daemon.
struct Ui {
    window: adw::ApplicationWindow,
    pages: gtk::Stack,
    status: adw::StatusPage,
    spinner: gtk::Spinner,
    command: gtk::Label,
    retry: gtk::Button,
    header_controls: Vec<gtk::Widget>,
    view_actions: Vec<gtk::gio::SimpleAction>,
    /// Shows a state on the controls.
    sync: Box<dyn Fn(&State)>,
    /// A close waits for accepted writes.
    closing: Cell<bool>,
}

impl Ui {
    fn show(&self, notice: Option<Notice>) {
        let Some(notice) = notice else {
            self.spinner.set_spinning(false);
            self.pages.set_visible_child_name("controls");
            self.show_header_controls(true);
            return;
        };
        let (icon, title, description, command, retry) = match notice {
            Notice::Connecting => (None, tr("Connecting to BigSound"), String::new(), None, false),
            Notice::Starting => (
                None,
                tr("Starting the audio engine"),
                tr("BigSound will be ready in a moment."),
                None,
                false,
            ),
            Notice::Unreachable(error) => (
                Some("dialog-warning-symbolic"),
                tr("BigSound service unavailable"),
                tr("The BigSound service did not answer: {error}. It starts again on its own; to start it now, run:")
                    .replace("{error}", &error),
                Some("systemctl --user start bigsound-daemon.service"),
                false,
            ),
            Notice::Failed(detail) => (
                Some("dialog-error-symbolic"),
                tr("The audio engine stopped"),
                format!(
                    "{} {}",
                    engine_failure(&detail),
                    tr("The system log has the details:")
                ),
                Some("journalctl --user -u bigsound-filter-chain.service"),
                true,
            ),
            Notice::Missing(detail) => (
                Some("dialog-error-symbolic"),
                tr("The audio engine is not installed"),
                tr("Its service, bigsound-filter-chain.service, is not available ({reason}). Reinstall BigSound, then try again.")
                    .replace("{reason}", &detail),
                None,
                true,
            ),
            Notice::Masked => (
                Some("action-unavailable-symbolic"),
                tr("The audio engine is turned off"),
                tr("Its service, bigsound-filter-chain.service, is masked. To turn it back on, run:"),
                Some("systemctl --user unmask bigsound-filter-chain.service"),
                false,
            ),
        };
        self.status.set_icon_name(icon);
        self.spinner.set_visible(icon.is_none());
        self.spinner.set_spinning(icon.is_none());
        self.spinner
            .update_property(&[gtk::accessible::Property::Label(&title)]);
        self.status.set_title(&title);
        self.status
            .set_description((!description.is_empty()).then_some(description.as_str()));
        self.command.set_visible(command.is_some());
        self.command.set_text(command.unwrap_or_default());
        self.retry.set_visible(retry);
        self.retry.set_sensitive(true);
        self.pages.set_visible_child_name("status");
        self.show_header_controls(false);
    }

    /// The profile reset and the view switcher act on the controls only.
    fn show_header_controls(&self, visible: bool) {
        for widget in &self.header_controls {
            widget.set_visible(visible);
        }
        for action in &self.view_actions {
            action.set_enabled(visible);
        }
    }
}

/// The app's side of the daemon connection. Widget closures hold it weakly.
struct Client {
    proxy: RefCell<Option<Proxy<'static>>>,
    /// Writes not handed to the daemon yet, in order.
    queue: RefCell<VecDeque<Command>>,
    /// Writes accepted from the controls and not finished.
    pending: Cell<usize>,
    writing: Cell<bool>,
    /// The state the daemon last confirmed.
    confirmed: RefCell<Option<State>>,
    /// Numbers the `GetState` requests; only the newest reply is shown.
    requests: Cell<u64>,
    ui: OnceCell<Ui>,
}

impl Client {
    fn ui(&self) -> &Ui {
        self.ui
            .get()
            .expect("the window is built before the client runs")
    }

    fn send(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, command: Command) {
        if self.queue.borrow().len() >= QUEUE_LIMIT {
            show_bus_error(widget, &tr("Audio controls are busy. Please try again."));
            return;
        }
        self.queue.borrow_mut().push_back(command);
        self.pending.set(self.pending.get() + 1);
        if !self.writing.replace(true) {
            glib::spawn_future_local(Rc::clone(self).write());
        }
    }

    /// Hand the queued writes to the daemon in order, slider bursts
    /// coalesced, and show the state it confirms after each.
    async fn write(self: Rc<Self>) {
        loop {
            let batch: Vec<Command> = self.queue.borrow_mut().drain(..).collect();
            if batch.is_empty() {
                self.writing.set(false);
                return;
            }
            let proxy = self.proxy.borrow().clone();
            for (job, completed) in daemon::coalesce(batch) {
                let mut error = None;
                let mut state = None;
                match &proxy {
                    Some(proxy) => {
                        for command in job {
                            if let Err(failure) = daemon::run(proxy, command).await {
                                error.get_or_insert_with(|| failure.to_string());
                            }
                        }
                        match daemon::state(proxy).await {
                            Ok(confirmed) => state = Some(confirmed),
                            Err(failure) => {
                                error.get_or_insert_with(|| failure.to_string());
                            }
                        }
                    }
                    None => error = Some(tr("BigSound service unavailable")),
                }
                self.finish(completed, state, error);
            }
        }
    }

    fn finish(&self, completed: usize, state: Option<State>, error: Option<String>) {
        let ui = self.ui();
        self.pending
            .set(self.pending.get().saturating_sub(completed));
        if let Some(error) = error {
            ui.closing.set(false);
            ui.window.set_cursor_from_name(None);
            show_bus_error(&ui.window, &error);
        }
        if let Some(state) = state {
            *self.confirmed.borrow_mut() = Some(state);
        }
        if self.pending.get() == 0 {
            // Without a fresh state, the last confirmed one replaces any
            // slider value the daemon never accepted.
            if let Some(state) = self.confirmed.borrow().as_ref() {
                self.present(state);
            }
            if ui.closing.get() {
                ui.window.set_cursor_from_name(None);
                ui.window.close();
            }
        }
    }

    fn present(&self, state: &State) {
        let ui = self.ui();
        (ui.sync)(state);
        ui.show(Notice::for_state(state));
    }

    async fn refresh(self: Rc<Self>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let request = self.requests.get() + 1;
        self.requests.set(request);
        let reply = daemon::state(&proxy).await;
        if self.requests.get() != request {
            return;
        }
        match reply {
            Ok(state) => {
                if self.pending.get() == 0 {
                    self.present(&state);
                }
                *self.confirmed.borrow_mut() = Some(state);
            }
            Err(error) => self.ui().show(Some(Notice::Unreachable(error.to_string()))),
        }
    }

    /// Connect, show the daemon's state and follow it: a new state after
    /// every `StateChanged`, and the service going away or coming back.
    async fn follow(self: Rc<Self>) {
        let proxy = match daemon::connect().await {
            Ok(proxy) => proxy,
            Err(error) => {
                self.ui().show(Some(Notice::Unreachable(error.to_string())));
                return;
            }
        };
        *self.proxy.borrow_mut() = Some(proxy.clone());
        let streams = async {
            let changes = proxy.receive_signal("StateChanged").await?;
            let owners = proxy.receive_owner_changed().await?;
            zbus::Result::Ok((changes, owners))
        };
        let (mut changes, mut owners) = match streams.await {
            Ok(streams) => streams,
            Err(error) => {
                self.ui().show(Some(Notice::Unreachable(error.to_string())));
                return;
            }
        };
        Rc::clone(&self).refresh().await;
        glib::spawn_future_local({
            let client = Rc::clone(&self);
            async move {
                while let Some(owner) = daemon::next(&mut owners).await {
                    if owner.is_some() {
                        Rc::clone(&client).refresh().await;
                    } else {
                        client.ui().show(Some(Notice::Unreachable(tr(
                            "The BigSound service stopped",
                        ))));
                    }
                }
            }
        });
        while daemon::next(&mut changes).await.is_some() {
            Rc::clone(&self).refresh().await;
        }
    }

    async fn start_engine(self: Rc<Self>) {
        let ui = self.ui();
        ui.retry.set_sensitive(false);
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        // Success shows as the engine's state changing.
        if let Err(error) = daemon::start_engine(&proxy).await {
            ui.retry.set_sensitive(true);
            show_bus_error(&ui.window, &error.to_string());
        }
    }
}

fn send(client: &Weak<Client>, widget: &impl IsA<gtk::Widget>, command: Command) {
    if let Some(client) = client.upgrade() {
        client.send(widget, command);
    }
}

fn build_window(app: &adw::Application) {
    let names = Rc::new(RefCell::new(Vec::<String>::new()));
    let profile = Rc::new(RefCell::new(String::new()));
    let updating = Rc::new(Cell::new(false));
    let controls: Controls = Rc::new(RefCell::new(Vec::new()));
    let client = Rc::new(Client {
        proxy: RefCell::new(None),
        queue: RefCell::new(VecDeque::new()),
        pending: Cell::new(0),
        writing: Cell::new(false),
        confirmed: RefCell::new(None),
        requests: Cell::new(0),
        ui: OnceCell::new(),
    });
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
            Some(client) if client.pending.get() > 0 => {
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
        "While on, BigSound stays the system output: speakers or headphones chosen in the system sound menu, and Bluetooth devices as they connect, play with processing.",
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
    let output = adw::ComboRow::builder()
        .title(tr("Output device"))
        .subtitle(tr("Which speakers or headphones BigSound plays through"))
        .build();
    let devices = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    {
        let client = dispatch.clone();
        let updating = updating.clone();
        let devices = devices.clone();
        output.connect_selected_notify(move |row| {
            if updating.get() {
                return;
            }
            let name = if row.selected() == 0 {
                String::new()
            } else {
                let Some(name) = devices
                    .borrow()
                    .get(row.selected() as usize - 1)
                    .map(|v| v.0.clone())
                else {
                    return;
                };
                name
            };
            send(&client, row, Command::Output(name));
        });
    }
    routing.add(&output);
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
    let retry = gtk::Button::with_label(&tr("Try again"));
    retry.set_halign(gtk::Align::Center);
    retry.add_css_class("pill");
    retry.add_css_class("suggested-action");
    {
        let client = dispatch.clone();
        retry.connect_clicked(move |_| {
            if let Some(client) = client.upgrade() {
                glib::spawn_future_local(client.start_engine());
            }
        });
    }
    status_box.append(&retry);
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
        let output = output.clone();
        let devices = devices.clone();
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
            if *devices.borrow() != state.devices || output.model().is_none() {
                let mut labels = vec![tr("Automatic")];
                labels.extend(state.devices.iter().map(|v| v.1.clone()));
                let references: Vec<&str> = labels.iter().map(String::as_str).collect();
                output.set_model(Some(&gtk::StringList::new(&references)));
                *devices.borrow_mut() = state.devices.clone();
            }
            let selected = state
                .devices
                .iter()
                .position(|v| v.0 == state.output)
                .map(|i| i + 1)
                .unwrap_or(0);
            output.set_selected(selected as u32);
            for (widget, spec) in controls.borrow().iter() {
                if let Some(value) = state.parameters.get(spec.param) {
                    match widget {
                        Control::Scale(scale) => scale.set_value(*value),
                        Control::Switch(switch) => switch.set_active(*value > 0.5),
                    }
                }
            }
            for ((title, param, maximum), (label, bar)) in SUMMARY.iter().zip(bars.iter()) {
                if let Some(value) = state.parameters.get(*param) {
                    let formatted = if *param == "bigspace:width" {
                        format!("{}×", factor_text(*value))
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
        retry,
        header_controls: vec![reset.upcast(), switcher.upcast()],
        view_actions,
        sync,
        closing: Cell::new(false),
    };
    ui.show(Some(Notice::Connecting));
    if client.ui.set(ui).is_err() {
        unreachable!("one window per client");
    }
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
    fn all_bundled_profiles_fit_the_seventeen_exposed_controls() {
        let specs = slider_specs();
        assert_eq!(specs.len(), 17);
        let names: std::collections::BTreeSet<_> = specs.iter().map(|s| s.param).collect();
        assert_eq!(names.len(), 17);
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
            assert_eq!(params.len(), 17);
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
