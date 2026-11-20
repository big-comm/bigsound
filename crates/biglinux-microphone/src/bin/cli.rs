//! CLI entry point (`biglinux-microphone-cli`).
//!
//! Subcommands:
//!
//! | Command | Action |
//! |---------|--------|
//! | *(none)* / `settings` | Dump current settings as JSON |
//! | `apply`        | Publish the settings to BigSound's WirePlumber script |
//! | `list-apps`    | Scan the PipeWire graph for routable audio streams |
//! | `autostart`    | Reconcile graph with saved settings (login hook) |
//! | `toggle-mic`   | Flip the master noise-reduction toggle and re-apply |
//! | `set`          | Set named settings to given values and re-apply |
//! | `get`          | Print one output filter setting in the words `set` takes |
//! | `show`         | Print the settings every microphone follows in the words `set` takes |
//! | `render`       | Print the entry every microphone would play with settings changed |
//! | `microphone`   | Show, render, set or reset one microphone's own chain |
//! | `status`       | Print one-line JSON: `{"mic_enabled":…,"output_enabled":…}` |

// allow-noisy-log: what each command prints on stdout is its interface.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use biglinux_microphone::config::{AppSettings, MicrophoneChain, shared_view};
use biglinux_microphone::pipeline;
use biglinux_microphone::services::pipewire::{
    AGC_UNIT, StreamDirection, current_streams, recover_capture, snapshot_sources,
};
use biglinux_microphone::services::{listen_back, mirror};
use bigsound_core::microphone_chains as chain;

/// Subcommand parsed from `argv[1]`. Keeping the dispatch in an enum
/// (rather than a 16-arm string match) lets `clippy::match_same_arms`
/// stay strict and gives a single source of truth for `print_help`.
#[derive(Debug, Clone, Copy)]
enum Cmd {
    Help,
    Settings,
    Apply,
    ListApps,
    Calibrate,
    LevelRange,
    ListenBack,
    Latency,
    Profile,
    RecoverMic,
    Autostart,
    Agc,
    ToggleMic,
    Set,
    Get,
    Show,
    Render,
    Microphone,
    Status,
    Doctor,
    Repair,
    Models,
    EqPresets,
    PreviewQuantum,
}

/// One writable setting, named on the command line. Deliberately a short
/// allow-list: `settings` already dumps the whole file for anything a
/// caller only needs to read, and every name here is one a surface drives.
#[derive(Debug, Clone, Copy)]
enum Key {
    Mic,
    Denoiser,
    SilenceGate,
    SilenceCurve,
    DfnPostFilter,
    DfnSnrGate,
    DfnStartupMute,
    MicIntensity,
    VoiceGate,
    VoiceGateDepth,
    VoiceSensitivity,
    Echo,
    EchoAsyncDelay,
    EchoTrackDelay,
    EchoHbGuard,
    EchoReferenceBypass,
    OutputModel,
    OutputIntensity,
    OutputChannels,
    OutputFilterNotice,
    OutputVoices,
    Equalizer,
    Model,
    Hpf,
    Gate,
    GateIntensity,
    Compressor,
    CompressorIntensity,
    MicEqualizer,
    MicEqPreset,
    MicEqBands,
    EqualizerPreset,
}

impl Key {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            chain::SWITCH => Self::Mic,
            chain::DENOISER => Self::Denoiser,
            "silence-gate" => Self::SilenceGate,
            "silence-curve" => Self::SilenceCurve,
            "dfn-post-filter" => Self::DfnPostFilter,
            "dfn-snr-gate" => Self::DfnSnrGate,
            "dfn-startup-mute" => Self::DfnStartupMute,
            chain::INTENSITY => Self::MicIntensity,
            "voice-gate" => Self::VoiceGate,
            "voice-gate-depth" => Self::VoiceGateDepth,
            "voice-sensitivity" => Self::VoiceSensitivity,
            chain::ECHO => Self::Echo,
            "echo-async-delay" => Self::EchoAsyncDelay,
            "echo-track-delay" => Self::EchoTrackDelay,
            "echo-hb-guard" => Self::EchoHbGuard,
            "echo-reference-bypass" => Self::EchoReferenceBypass,
            "output-model" => Self::OutputModel,
            "output-intensity" => Self::OutputIntensity,
            "output-channels" => Self::OutputChannels,
            "output-filter-notice" => Self::OutputFilterNotice,
            "output-voices" => Self::OutputVoices,
            "equalizer" => Self::Equalizer,
            chain::MODEL => Self::Model,
            chain::HIGH_PASS => Self::Hpf,
            chain::GATE => Self::Gate,
            chain::GATE_INTENSITY => Self::GateIntensity,
            chain::COMPRESSOR => Self::Compressor,
            chain::COMPRESSOR_INTENSITY => Self::CompressorIntensity,
            chain::EQUALIZER => Self::MicEqualizer,
            chain::EQUALIZER_PRESET => Self::MicEqPreset,
            chain::EQUALIZER_BANDS => Self::MicEqBands,
            "eq-preset" => Self::EqualizerPreset,
            _ => return None,
        })
    }

    /// Whether the key sets a section of a microphone's own chain (see
    /// [`MicrophoneChain`]), and nothing else.
    fn of_chain(self) -> bool {
        matches!(
            self,
            Self::Denoiser
                | Self::Model
                | Self::MicIntensity
                | Self::Gate
                | Self::GateIntensity
                | Self::Hpf
                | Self::Compressor
                | Self::CompressorIntensity
                | Self::MicEqualizer
                | Self::MicEqPreset
                | Self::MicEqBands
        )
    }

    const NAMES: &'static str = "mic, denoiser, silence-gate, silence-curve, dfn-post-filter, dfn-snr-gate, dfn-startup-mute, mic-intensity, voice-gate, voice-gate-depth, voice-sensitivity, echo, echo-async-delay, echo-track-delay, echo-hb-guard, echo-reference-bypass, output-model, output-intensity, output-channels, output-filter-notice, output-voices, \
                                 equalizer, model, hpf, gate, \
                                 gate-intensity, compressor, compressor-intensity, mic-equalizer, \
                                 mic-eq-preset, mic-eq-bands, eq-preset";
}

impl Cmd {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "--help" | "-h" | "help" => Self::Help,
            "settings" => Self::Settings,
            "apply" => Self::Apply,
            "list-apps" => Self::ListApps,
            "calibrate" => Self::Calibrate,
            "level-range" => Self::LevelRange,
            "listen-back" => Self::ListenBack,
            "latency" => Self::Latency,
            "profile" => Self::Profile,
            "recover-mic" => Self::RecoverMic,
            "autostart" => Self::Autostart,
            "agc" => Self::Agc,
            "toggle-mic" => Self::ToggleMic,
            "set" => Self::Set,
            "get" => Self::Get,
            "show" => Self::Show,
            "render" => Self::Render,
            "microphone" => Self::Microphone,
            "status" => Self::Status,
            "doctor" => Self::Doctor,
            "models" => Self::Models,
            "eq-presets" => Self::EqPresets,
            "preview-quantum" => Self::PreviewQuantum,
            "repair" => Self::Repair,
            _ => return None,
        })
    }

    fn run(self, args: &mut impl Iterator<Item = String>) -> ExitCode {
        match self {
            Self::Help => {
                print_help();
                ExitCode::SUCCESS
            }
            Self::Settings => dump_settings(),
            Self::Apply => reconcile_saved(),
            Self::ListApps => list_audio_apps(),
            Self::Calibrate => published(calibrate(args.next(), args.next())),
            Self::LevelRange => published(level_range(&args.collect::<Vec<_>>())),
            Self::ListenBack => listen_back(args.next()),
            Self::Latency => print_latency(args.next()),
            Self::Profile => profile(args.next(), args.next()),
            Self::RecoverMic => recover_mic(),
            Self::Autostart => autostart(),
            Self::Agc => biglinux_microphone::agc::run(),
            Self::ToggleMic => published(toggle_mic()),
            Self::Set => published(set_settings(&args.collect::<Vec<_>>())),
            Self::Get => get_one(args.next()),
            Self::Show => show_shared(),
            Self::Render => render_shared(&args.collect::<Vec<_>>()),
            Self::Microphone => microphone(args.next(), args.collect()),
            Self::Status => print_status(),
            Self::Doctor => biglinux_microphone::diagnostics::doctor(),
            Self::Repair => repair(),
            Self::Models => print_models(),
            Self::EqPresets => print_eq_presets(),
            Self::PreviewQuantum => biglinux_microphone::services::preview::run_child(args.next()),
        }
    }
}

/// Print every noise model with the shared object and label that drive it,
/// as JSON.
///
/// Exists so the calibration harness can measure the plugins we actually
/// ship instead of the ONNX files they were built from, without keeping a
/// second copy of the paths that would disagree with this one after any
/// rename.
fn print_models() -> ExitCode {
    use biglinux_microphone::config::NoiseModel;

    // Serialized rather than assembled by hand: the filter string carries
    // plugin paths and labels, and escaping those into JSON by hand is a rule
    // that has to be maintained against whatever a future path contains.
    #[derive(serde::Serialize)]
    struct ModelRow {
        id: u8,
        plugin: &'static str,
        label: &'static str,
        sample_rate: u32,
        loadable: bool,
        ffmpeg_filter: String,
    }

    let rows: Vec<ModelRow> = NoiseModel::ALL
        .into_iter()
        .map(|model| {
            let (plugin, label) = model.plugin_and_label();
            let loadable = model.plugin_available();
            // Full strength: a benchmark measures what the model can do, and
            // anything less mixes the model's output with the input.
            let ffmpeg_filter = if loadable {
                format!("ladspa=file={plugin}:plugin={label}:controls=c0=100.00")
            } else {
                String::new()
            };
            ModelRow {
                id: model.into(),
                plugin,
                label,
                sample_rate: 48_000,
                loadable,
                ffmpeg_filter,
            }
        })
        .collect();
    match serde_json::to_string_pretty(&rows) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => exit_with_error(&format!("models: {error}")),
    }
}

/// Print the equalizer preset ids as a JSON array, so a UI can populate its
/// preset picker from the same source of truth `set eq-preset` validates against.
fn print_eq_presets() -> ExitCode {
    match serde_json::to_string(&biglinux_microphone::config::eq_preset_ids()) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => exit_with_error(&format!("eq-presets: {error}")),
    }
}

fn main() -> ExitCode {
    env_logger::init_from_env(env_logger::Env::new().filter("BIGLINUX_MICROPHONE_LOG"));
    // Messages only: the output sink is named in the caller's language.
    // SAFETY: no other thread exists yet, and the argument is a valid C string.
    unsafe { libc::setlocale(libc::LC_MESSAGES, c"".as_ptr()) };

    let mut args = std::env::args().skip(1);
    let raw = args.next().unwrap_or_else(|| "settings".to_owned());

    if let Some(cmd) = Cmd::parse(&raw) {
        cmd.run(&mut args)
    } else {
        eprintln!("unknown command: {raw}\n");
        print_help();
        ExitCode::FAILURE
    }
}

fn print_help() {
    println!(
        "biglinux-microphone-cli {version}

USAGE:
    biglinux-microphone-cli <command>

COMMANDS:
    settings        Dump persisted settings as JSON (default)
    apply           Publish the saved settings to BigSound's WirePlumber
                    script and start or stop the level daemon
    list-apps       Scan the PipeWire graph for routable audio streams
    calibrate [quick|position] [<microphone>]
                    Level the default microphone, or the one whose node.name
                    is <microphone>, while somebody speaks, for a few
                    seconds, and save where it landed. quick (the default)
                    starts a round and sets the everyday volume; position
                    measures another place the same person speaks from and
                    widens the window the level daemon works inside. SIGTERM
                    while it listens cancels it and puts the volume back
    level-range <low%> <high%>|off [<microphone>]
                    Draw by hand the range the level daemon may move the capture
                    volume inside, for the default microphone or the one whose
                    node.name is <microphone>. Two measurements draw it
                    automatically; this is the fine adjustment, and `off`
                    gives up following the voice at all
    listen-back <microphone>
                    Play the microphone whose node.name is <microphone>
                    through the output in use two seconds late, until
                    standard input closes or SIGTERM arrives. On speakers
                    the microphone hears itself: use headphones
    latency [model] What the microphone path costs, stage by stage, with the
                    provenance of every figure and a list of what no cheap
                    measurement can see
    profile list|save <name>|apply <name>|delete <name>
                    Scenarios: a whole set of preferences under a name. A
                    scenario remembers the microphone it wants but never a
                    calibration, which is a measurement rather than a choice
    recover-mic     Activate a capture profile and a default microphone when
                    the session has none; prints the device it restored
    models          Print one JSON row per noise model: plugin, label,
                    sample rate and whether that plugin is installed
    eq-presets      Print the equalizer preset ids as a JSON array
    autostart       Retire what older releases left, then apply (runs at
                    each start of WirePlumber via the systemd user unit)
    toggle-mic      Flip the master mic noise-reduction switch and apply;
                    the switch also turns BigSound's voice filter off
    get output-model|output-intensity|output-channels
                    Print one output filter setting in the words set takes
    show            Print, as one JSON object, the settings every microphone
                    without its own chain follows, in the words set takes:
                    mic, echo and the chain as microphone show prints it
    render [<setting> <value>]...
                    Print the capture entry every microphone without its
                    own chain would play with the settings changed,
                    changing nothing
    microphone show <key>...
                    Print, as one JSON object by key, the chain each
                    microphone plays in the words set takes, and whether
                    it is its own (own) or follows these settings. <key> is
                    the one BigSound's WirePlumber script gives it:
                    <node.name>::<active port>, or the node.name alone
    microphone render <key> [<setting> <value>]...
                    Print the capture entry the microphone would play with
                    the settings changed, changing nothing
    microphone set <key> <setting> <value> [<setting> <value>]...
                    Change the microphone's own chain, starting from these
                    settings when it has none, and apply. Settings: denoiser,
                    model, mic-intensity, gate, gate-intensity, hpf,
                    compressor, compressor-intensity, mic-equalizer,
                    mic-eq-preset, mic-eq-bands, as set takes them
    microphone reset <key>
                    The microphone follows these settings again
    set <key> <value> [<key> <value>]...
                    Set named settings and apply, all or none. On/off keys: mic,
                    denoiser, silence-gate, output-voices, equalizer. echo
                    takes auto, on or off. Percentage keys, 0 to 100: mic-intensity,
                    voice-clarity, gate-intensity,
                    compressor-intensity. model takes dfn3 or dpdfnet. voice-gate is on/off for the chosen model and
                    voice-gate-depth takes 1 to 60 dB, voice-sensitivity
                    1 (keeps quiet voices) to 5 (mutes more noise).
                    On/off keys: hpf, gate, compressor, mic-equalizer.
                    mic-eq-preset (mic) and eq-preset (output) take one
                    of the names from the eq-presets command.
                    BigSound's voice filter keeps its own output-model,
                    output-intensity (0 to 100) and output-channels
                    (stereo or mono); they apply without disconnecting
                    the programs playing into it.
    status          Print one-line JSON with current enable flags
    doctor          Run end-to-end diagnostics (use this when the GUI
                    toggle does nothing on a freshly-installed system)
    repair          The same as apply.
    help            Show this message",
        version = env!("CARGO_PKG_VERSION"),
    );
}

fn dump_settings() -> ExitCode {
    let s = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    match serde_json::to_string_pretty(&s) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => exit_with_error(&format!("serialise settings: {e}")),
    }
}

/// After a command that wrote the settings and ended with `code`, with the
/// settings' lock released, publish the microphones' entries into
/// BigSound's mirror under BigSound's lock: the two locks never nest. Run
/// whatever `code` is, as a write that failed further on was still saved.
fn published(code: ExitCode) -> ExitCode {
    match biglinux_microphone::services::mirror::publish_mirror() {
        Ok(()) => code,
        Err(error) => exit_with_error(&format!(
            "the microphone settings are saved, but the microphones do not follow them yet: {error}"
        )),
    }
}

fn exit_with_error(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

/// Reconcile the live PipeWire graph with whatever `settings.json`
/// currently asks for. Called by the systemd user unit on login and
/// available manually for `biglinux-microphone-cli autostart`.
fn autostart() -> ExitCode {
    pipeline::purge_legacy_files();
    // Before reconciling a chain, make sure there is something to put in it: a
    // saved card profile the device no longer offers leaves a machine with no
    // capture source at all, and that survives every reboot until somebody
    // notices the picker is empty.
    recover_capture();
    reconcile_saved()
}

/// Scenarios: whole sets of preferences under a name.
///
/// `apply` is the only verb here that touches audio, and it does it once: one
/// settings write, one reconcile. Anything that looked like a loop of `set`
/// calls would be a dozen writes and a dozen chances of an audible gap.
fn profile(verb: Option<String>, name: Option<String>) -> ExitCode {
    use biglinux_microphone::services::profiles;

    let verb = verb.unwrap_or_else(|| "list".into());
    match (verb.as_str(), name) {
        ("list", _) => {
            let listed = profiles::list(&AppSettings::load());
            match serde_json::to_string(&listed) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(error) => exit_with_error(&error.to_string()),
            }
        }
        ("save", Some(label)) => published(match profiles::save(&label) {
            Ok(name) => {
                println!("{name}");
                ExitCode::SUCCESS
            }
            Err(error) => exit_with_error(&error),
        }),
        ("apply", Some(name)) => published(match profiles::apply(&name) {
            Ok(applied) => {
                println!("{}", serde_json::to_string(&applied).unwrap_or_default());
                ExitCode::SUCCESS
            }
            Err(error) => exit_with_error(&error),
        }),
        ("delete", Some(name)) => published(match profiles::delete(&name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => exit_with_error(&error),
        }),
        ("save" | "apply" | "delete", None) => {
            exit_with_error(&format!("profile {verb}: needs a name"))
        }
        _ => exit_with_error("profile: use list, save, apply or delete"),
    }
}

/// What the microphone path costs, stage by stage, as JSON.
///
/// With a model name, the figure that model *would* contribute — so a picker
/// can label each option with a real number without switching to it first.
fn print_latency(model: Option<String>) -> ExitCode {
    let model = match model
        .as_deref()
        .map(biglinux_microphone::config::NoiseModel::parse)
    {
        Some(Some(model)) => Some(model),
        Some(None) => return exit_with_error("latency: unknown model"),
        None => None,
    };
    let report = biglinux_microphone::services::latency::report(&AppSettings::load(), model);
    match serde_json::to_string(&report) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => exit_with_error(&error.to_string()),
    }
}

/// How long a pass may run before it gives up on hearing anybody. Long enough to
/// say a sentence, short enough that nobody wonders whether it is stuck.
const CALIBRATION_SECONDS: f64 = 8.0;

/// Set by SIGTERM once [`catch_sigterm`] ran: a command that watches it ends
/// cleanly, putting back what it changed, instead of dying.
static TERMINATED: AtomicBool = AtomicBool::new(false);

extern "C" fn terminated(_signal: libc::c_int) {
    TERMINATED.store(true, Ordering::Relaxed);
}

/// Make SIGTERM set [`TERMINATED`] instead of killing the command.
fn catch_sigterm() -> &'static AtomicBool {
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe,
    // and it is a valid `extern "C" fn(c_int)` for the life of the program.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            terminated as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
    }
    &TERMINATED
}

/// Level this microphone while the person speaks, and write down where it landed.
///
/// Every pass is the same measurement; only what is done with the number
/// differs. `quick` is the first one: it sets the everyday volume and forgets
/// any window an earlier round left behind. `position` is the same person
/// speaking from somewhere else, and all it does is widen the window to hold
/// that place too — which is all the level daemon needs, since it only ever
/// asks where this microphone is quietest and where it is loudest.
/// `microphone`, a `node.name`, levels that microphone instead of the default.
fn calibrate(pass: Option<String>, microphone: Option<String>) -> ExitCode {
    let pass = pass.unwrap_or_else(|| "quick".into());
    if !matches!(pass.as_str(), "quick" | "position") {
        return exit_with_error(&format!(
            "calibrate: unknown pass `{pass}`. Use quick or position"
        ));
    }
    let completed = match biglinux_microphone::agc::calibrate_held(
        CALIBRATION_SECONDS,
        microphone.as_deref(),
        catch_sigterm(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => return exit_with_error(&error),
    };
    let outcome = &completed.outcome;
    let report = serde_json::to_string(outcome).unwrap_or_default();
    if !outcome.heard_speech {
        println!("{report}");
        // Saving this would record the room, not the person. The pass has already
        // restored an owned change when it was safe; see volume_restored.
        return exit_with_error("no speech was heard; nothing was saved");
    }
    let (_lock, settings) = match save_calibration(pass == "position", outcome) {
        Ok(saved) => saved,
        Err(error) => {
            return exit_with_error(&format!(
                "calibration settings were not saved: {error}; microphone volume may already have changed"
            ));
        }
    };
    // Success becomes visible only after persistence completed.
    println!("{report}");
    drop(completed); // the daemon may resume only after the new range was saved
    // The one thing that does depend on this file: the level daemon exists only
    // while some device has a window for it to work inside.
    run_level_daemon(&settings);
    ExitCode::SUCCESS
}

/// Record a pass for its microphone, as a further place when `position`, and
/// return the lock the save was made under so the caller keeps holding it.
fn save_calibration(
    position: bool,
    outcome: &biglinux_microphone::agc::Outcome,
) -> Result<(biglinux_microphone::config::storage::SettingsLock, AppSettings), String> {
    let lock = biglinux_microphone::config::storage::SettingsLock::acquire()
        .map_err(|error| error.to_string())?;
    let mut settings = AppSettings::load_strict().map_err(|error| error.to_string())?;
    let device = settings
        .mic_calibration
        .devices
        .entry(outcome.device.clone())
        .or_default();
    if position {
        device.add_place(outcome.volume, outcome.voice);
    } else {
        device.start_round(outcome.volume, outcome.voice);
    }
    // Save the number, and touch nothing else. A calibration changes no graph
    // topology, so reconciling the whole graph here tears down and re-routes
    // playback that has nothing to do with the microphone: on this machine,
    // every pass stopped the route watcher and restarted output units
    // underneath whatever was playing.
    settings.save().map_err(|error| error.to_string())?;
    Ok((lock, settings))
}

/// Start the level daemon while some microphone has a window for it to work
/// inside, and stop it otherwise; a failure is only a warning, as the
/// settings are saved.
fn run_level_daemon(settings: &AppSettings) {
    let wanted = settings
        .mic_calibration
        .devices
        .values()
        .any(|d| d.window().is_some());
    if let Err(error) = biglinux_microphone::services::pipewire::set_unit_running(AGC_UNIT, wanted)
    {
        eprintln!(
            "warning: the level daemon could not be {}: {error}",
            if wanted { "started" } else { "stopped" }
        );
    }
}

/// The `node.name` of `microphone` when the session has it, else of the
/// default microphone.
fn range_microphone(microphone: Option<&String>) -> Result<String, String> {
    let (sources, default_id) = snapshot_sources();
    sources
        .into_iter()
        .find(|s| {
            !s.node_name.is_empty()
                && microphone.map_or(Some(s.node_id) == default_id, |name| s.node_name == *name)
        })
        .map(|s| s.node_name)
        .ok_or_else(|| match microphone {
            Some(name) => format!("{name} is no real microphone of this session"),
            None => "no default microphone to draw a range for".to_owned(),
        })
}

/// Draw the level daemon's window by hand, for the default microphone or the
/// one whose `node.name` ends `args`.
///
/// Saves and touches nothing else, for the same reason the calibration pass
/// does not: a window is a number in a file, no graph changes with it, and
/// reconciling the whole graph here tears down playback that has nothing to do
/// with the microphone. The one thing that does follow is the daemon itself,
/// which exists only while some device has a window for it to work inside.
fn level_range(args: &[String]) -> ExitCode {
    let (bounds, microphone) = match args {
        [off, rest @ ..] if off == "off" && rest.len() <= 1 => (None, rest.first()),
        [low, high, rest @ ..] if low != "off" && rest.len() <= 1 => {
            (Some((low, high)), rest.first())
        }
        _ => return exit_with_error("level-range: give a low and a high percentage, or `off`"),
    };
    let device = match range_microphone(microphone) {
        Ok(device) => device,
        Err(error) => return exit_with_error(&format!("level-range: {error}")),
    };
    let _lock = match biglinux_microphone::config::storage::SettingsLock::acquire() {
        Ok(lock) => lock,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let entry = settings.mic_calibration.devices.entry(device).or_default();
    if let Some((low, high)) = bounds {
        let (Ok(low), Ok(high)) = (low.parse::<f32>(), high.parse::<f32>()) else {
            return exit_with_error("level-range: two percentages, for example `150 210`");
        };
        if let Err(error) = entry.set_window_percent(low, high) {
            return exit_with_error(&format!("level-range: {error}"));
        }
    } else {
        entry.clear_window();
    }
    if let Err(error) = settings.save() {
        return exit_with_error(&error.to_string());
    }
    run_level_daemon(&settings);
    ExitCode::SUCCESS
}

/// Play `microphone` back through the output in use until standard input
/// closes or SIGTERM arrives (see [`listen_back::play_back`]).
fn listen_back(microphone: Option<String>) -> ExitCode {
    let Some(microphone) = microphone else {
        return exit_with_error("listen-back: name the microphone by its node.name");
    };
    match listen_back::play_back(&microphone, catch_sigterm()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => exit_with_error(&format!("listen-back: {error}")),
    }
}

/// Bring a capture device back and print the one that answered, for the GUI's
/// "no microphone found" path. Silent success when a microphone was already
/// there; failure is a machine with no usable capture hardware at all.
fn recover_mic() -> ExitCode {
    match recover_capture() {
        Some(description) => {
            println!("{description}");
            ExitCode::SUCCESS
        }
        None => ExitCode::SUCCESS,
    }
}

/// Flip the mic master. Off cascades through every mic-side flag so
/// the Plasma applet (which has no fine-grained controls) actually
/// stops the mic loader instead of leaving it alive on
/// `echo_cancel`/`stereo` defaults. On only re-enables `noise_reduction`
/// — the user can re-enable individual sub-filters from the GUI.
fn toggle_mic() -> ExitCode {
    let _guard = match biglinux_microphone::config::storage::SettingsLock::acquire() {
        Ok(guard) => guard,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let enabled = !pipeline::mic_chain_wanted(&settings);
    settings.set_microphone_enabled(enabled);
    match apply_settings(&mut settings) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => exit_with_error(&error),
    }
}

/// Print one output filter setting in the words `set` takes for it.
fn get_one(key: Option<String>) -> ExitCode {
    let settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let output = &settings.output_filter;
    match key.as_deref().and_then(Key::parse) {
        Some(Key::OutputModel) => println!("{}", output.noise_reduction.model.word()),
        Some(Key::OutputIntensity) => {
            println!("{}", (output.noise_reduction.strength * 100.0).round());
        }
        Some(Key::OutputChannels) => println!("{}", channel_word(output.channel_mode)),
        _ => return exit_with_error("get: use output-model, output-intensity or output-channels"),
    }
    ExitCode::SUCCESS
}

fn channel_word(mode: biglinux_microphone::config::OutputChannelMode) -> &'static str {
    match mode {
        biglinux_microphone::config::OutputChannelMode::Stereo => "stereo",
        biglinux_microphone::config::OutputChannelMode::Mono => "mono",
    }
}

/// What one group of `set` keys did with the value it was handed.
enum Set {
    /// The key does not belong to this group; ask the next one.
    Other,
    Applied,
    Rejected(ExitCode),
}

/// Set the named settings of `pairs` and bring the graph in line with
/// them, all or none.
///
/// Switches take `on`/`off` rather than flipping, because a caller that
/// draws the current state can be looking at a stale read: the value it
/// sends is the value the person asked for, not a guess about the other
/// one.
fn set_settings(pairs: &[String]) -> ExitCode {
    let sets = match named_pairs("set", pairs) {
        Ok(sets) if !sets.is_empty() => sets,
        Ok(_) => {
            return exit_with_error(&format!(
                "set: needs a key and a value. Keys: {}",
                Key::NAMES
            ));
        }
        Err(code) => return code,
    };
    let _settings_lock = match biglinux_microphone::config::storage::SettingsLock::acquire() {
        Ok(lock) => lock,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    for (key, name, value) in &sets {
        if let Err(code) = set_key(*key, name, value, &mut settings) {
            return code;
        }
    }
    if let Err(error) = apply_settings(&mut settings) {
        return exit_with_error(&format!("set: {error}"));
    }
    for (_, name, value) in &sets {
        println!("set {name} = {value}");
    }
    ExitCode::SUCCESS
}

/// Print the settings every microphone without its own chain follows.
fn show_shared() -> ExitCode {
    let settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    match serde_json::to_string(&shared_view(&settings)) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => exit_with_error(&format!("serialise the settings: {e}")),
    }
}

/// Print the entry every microphone without its own chain would play with
/// the settings of `pairs` changed, changing nothing.
fn render_shared(pairs: &[String]) -> ExitCode {
    let sets = match named_pairs("render", pairs) {
        Ok(sets) => sets,
        Err(code) => return code,
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    for (key, name, value) in &sets {
        if let Err(code) = set_key(*key, name, value, &mut settings) {
            return code;
        }
    }
    println!("{}", pipeline::capture::every_microphone(&settings));
    ExitCode::SUCCESS
}

/// The `<setting> <value>` pairs of `pairs`, which `command` takes, by
/// their keys.
fn named_pairs<'a>(
    command: &str,
    pairs: &'a [String],
) -> Result<Vec<(Key, &'a str, &'a str)>, ExitCode> {
    let mut named = Vec::new();
    for pair in pairs.chunks(2) {
        let [name, value] = pair else {
            return Err(exit_with_error(&format!(
                "{command}: {} has no value",
                pair[0]
            )));
        };
        let Some(key) = Key::parse(name) else {
            return Err(exit_with_error(&format!(
                "{command}: unknown key `{name}`. Keys: {}",
                Key::NAMES
            )));
        };
        named.push((key, name.as_str(), value.as_str()));
    }
    Ok(named)
}

/// Set `key`, named `name`, to `value` on `settings`; the error said.
fn set_key(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Result<(), ExitCode> {
    // Every key belongs to exactly one group. They are asked in order, and the
    // first one that recognises the key owns it.
    const GROUPS: [fn(Key, &str, &str, &mut AppSettings) -> Set; 5] = [
        set_denoiser,
        set_denoiser_tuning,
        set_echo_and_output,
        set_mic_effects,
        set_mic_equalizer,
    ];
    for group in GROUPS {
        match group(key, name, value, settings) {
            Set::Other => {}
            Set::Rejected(code) => return Err(code),
            Set::Applied => return Ok(()),
        }
    }
    Err(exit_with_error(&format!(
        "set {name}: no writer for this key; this is a bug"
    )))
}

/// `microphone show|render|set|reset`: one microphone's own chain, kept in
/// BigSound's files.
fn microphone(verb: Option<String>, args: Vec<String>) -> ExitCode {
    let usage = "microphone: show <key>..., render <key> [<setting> <value>]..., \
                 set <key> <setting> <value>..., reset <key>";
    let Some((key, pairs)) = args.split_first() else {
        return exit_with_error(usage);
    };
    let result = match verb.as_deref() {
        Some("show") => return show_chains(&args),
        Some("reset") if pairs.is_empty() => mirror::reset_chain(key),
        Some(verb @ ("render" | "set")) => {
            let sets = match chain_sets(pairs) {
                Ok(sets) => sets,
                Err(code) => return code,
            };
            if verb == "set" && sets.is_empty() {
                return exit_with_error(usage);
            }
            let change = |settings: &mut AppSettings| {
                for (key, name, value) in &sets {
                    set_key(*key, name, value, settings)
                        .map_err(|_| format!("set {name} {value}"))?;
                }
                Ok(())
            };
            if verb == "set" {
                mirror::change_chain(key, change)
            } else {
                mirror::changed_settings(key, change).map(|(settings, _)| {
                    println!("{}", pipeline::capture::every_microphone(&settings));
                })
            }
        }
        _ => return exit_with_error(usage),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => exit_with_error(&format!("microphone {key}: {error}")),
    }
}

/// The `<setting> <value>` pairs of `pairs`, each a key of a microphone's
/// chain, checked on default settings so a change makes them all or none.
fn chain_sets(pairs: &[String]) -> Result<Vec<(Key, &str, &str)>, ExitCode> {
    let sets = named_pairs("microphone", pairs)?;
    let mut scratch = AppSettings::default();
    for (key, name, value) in &sets {
        if !key.of_chain() {
            return Err(exit_with_error(&format!(
                "microphone: `{name}` is no setting of a microphone's chain"
            )));
        }
        set_key(*key, name, value, &mut scratch)?;
    }
    Ok(sets)
}

/// Print the chain each microphone of `keys` plays, by key.
fn show_chains(keys: &[String]) -> ExitCode {
    let settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let files = match bigsound_core::state_files::Files::read() {
        Ok(files) => files,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let mut shown = std::collections::BTreeMap::new();
    for key in keys {
        match mirror::microphone_settings(&settings, &files.microphone_chains, key) {
            Ok((played, own)) => {
                shown.insert(key, MicrophoneChain::of(&played).view(own));
            }
            Err(error) => return exit_with_error(&error.to_string()),
        }
    }
    match serde_json::to_string(&shown) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => exit_with_error(&format!("serialise the chains: {e}")),
    }
}

fn set_denoiser(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::Mic => match on_or_off(value) {
            Some(on) => settings.set_microphone_enabled(on),
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // The denoiser alone, so the equalizer (or any other effect) can run
        // without it. Enabling it lifts a master bypass; disabling it never
        // sets one — the chain stays up for whatever else is on.
        Key::Denoiser => match on_or_off(value) {
            Some(on) => {
                settings.noise_reduction.enabled = on;
                if on {
                    settings.mic_bypass = false;
                }
            }
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // The plugin's silence expander depth, as a 0..=100 slider onto 0..=40 dB
        // (0 = off).
        Key::SilenceGate => match fraction(value) {
            Some(part) => {
                let max = f32::from(biglinux_microphone::config::SILENCE_DEPTH_MAX);
                settings.noise_reduction.silence_depth = (part * max).round() as u8;
            }
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::MicIntensity => match fraction(value) {
            Some(part) => settings.noise_reduction.strength = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::VoiceGate => match on_or_off(value) {
            // Each model keeps its own choice: the gate is off on DPDFNet until
            // asked for.
            Some(on) if settings.noise_reduction.model.is_dfn3() => {
                settings.noise_reduction.voice_gate = on;
            }
            Some(on) => settings.noise_reduction.dpdfnet_voice_gate = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::VoiceGateDepth => match value.parse::<u8>() {
            Ok(depth)
                if (1..=biglinux_microphone::config::VOICE_GATE_DEPTH_MAX).contains(&depth) =>
            {
                settings.noise_reduction.voice_gate_depth_db = depth;
            }
            _ => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: 1..60 dB (60 mutes); voice-gate off turns it off"
                )));
            }
        },
        Key::VoiceSensitivity => match value.parse::<u8>() {
            Ok(level)
                if (1..=biglinux_microphone::config::VOICE_SENSITIVITY_MAX).contains(&level) =>
            {
                settings.noise_reduction.voice_sensitivity = level;
            }
            _ => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: 1 (sensitive) to 5 (strict), 3 is normal"
                )));
            }
        },
        // The microphone's model; the output filter keeps its own.
        Key::Model => match biglinux_microphone::config::NoiseModel::parse(value) {
            Some(model) => settings.noise_reduction.model = model,
            None => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of dfn3, dpdfnet"
                )));
            }
        },
        _ => return Set::Other,
    }
    Set::Applied
}

fn set_denoiser_tuning(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::DfnPostFilter => match value.parse::<f32>() {
            Ok(v) if v.is_finite() && (0.0..=1.0).contains(&v) => {
                settings.noise_reduction.post_filter_beta = v;
            }
            _ => {
                return Set::Rejected(exit_with_error(
                    "dfn-post-filter: finite beta in 0..1 (0 = off; test 0.02)",
                ));
            }
        },
        Key::DfnSnrGate => {
            if value == "auto" {
                settings.noise_reduction.min_snr_override_db = None;
            } else {
                match value.parse::<f32>() {
                    Ok(v) if v.is_finite() && (-40.0..=0.0).contains(&v) => {
                        settings.noise_reduction.min_snr_override_db = Some(v);
                    }
                    _ => {
                        return Set::Rejected(exit_with_error(
                            "dfn-snr-gate: -40..0 dB or auto; AEC voice cap still applies",
                        ));
                    }
                }
            }
        }
        Key::DfnStartupMute => match value.parse::<u16>() {
            Ok(v) if v <= 1000 => settings.noise_reduction.startup_mute_ms = v,
            _ => {
                return Set::Rejected(exit_with_error(
                    "dfn-startup-mute: 0..1000 ms; activation-only, requires reload",
                ));
            }
        },
        Key::SilenceCurve => match parse_silence_curve(name, value) {
            Ok(curve) => settings.noise_reduction.silence_curve_db = curve,
            Err(code) => return Set::Rejected(code),
        },
        _ => return Set::Other,
    }
    Set::Applied
}

/// The per-frequency silence floor, as comma-separated dB anchors. Empty,
/// `off` or `none` clears it.
fn parse_silence_curve(name: &str, value: &str) -> Result<Option<[f32; 10]>, ExitCode> {
    use biglinux_microphone::config::{SILENCE_ANCHOR_SENTINEL, SILENCE_ANCHORS};
    const _: () = assert!(SILENCE_ANCHORS == 10, "return type tracks SILENCE_ANCHORS");
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "off" || trimmed == "none" {
        return Ok(None);
    }
    let parsed: Result<Vec<f32>, _> = trimmed
        .split(',')
        .map(|p| p.trim().parse::<f32>())
        .collect();
    let Ok(vals) = parsed else {
        return Err(exit_with_error(&format!(
            "set {name}: `{value}` is not numbers"
        )));
    };
    if vals.len() != SILENCE_ANCHORS {
        return Err(exit_with_error(&format!(
            "set {name}: expected {SILENCE_ANCHORS} comma-separated dB values (or empty to clear)"
        )));
    }
    if vals.iter().any(|v| !v.is_finite()) {
        return Err(exit_with_error(&format!(
            "set {name}: values must be finite"
        )));
    }
    let mut curve = [SILENCE_ANCHOR_SENTINEL as f32; SILENCE_ANCHORS];
    for (dst, v) in curve.iter_mut().zip(vals) {
        *dst = v.clamp(SILENCE_ANCHOR_SENTINEL as f32, 0.0);
    }
    Ok(Some(curve))
}

fn set_echo_and_output(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        // §78: three answers, not two. `auto` records the rule: WirePlumber, which sees
        // which device the sound is going to, decides by it.
        Key::Echo => match biglinux_microphone::config::EchoMode::parse(value) {
            Some(mode) => {
                settings.echo_cancel.mode = mode;
                if mode != biglinux_microphone::config::EchoMode::Never {
                    settings.mic_bypass = false;
                }
            }
            None => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of auto, on, off"
                )));
            }
        },
        Key::EchoAsyncDelay | Key::EchoTrackDelay | Key::EchoHbGuard | Key::EchoReferenceBypass => {
            let Some(on) = on_or_off(value) else {
                return Set::Rejected(not_a_switch(name, value));
            };
            match key {
                Key::EchoAsyncDelay => settings.echo_cancel.gtcrn_async_delay = on,
                Key::EchoTrackDelay => settings.echo_cancel.gtcrn_track_delay = on,
                Key::EchoHbGuard => settings.echo_cancel.gtcrn_hb_guard = on,
                _ => settings.echo_cancel.gtcrn_reference_bypass = on,
            }
        }
        // BigSound's voice filter's own settings. Whether it runs is
        // BigSound's choice, so none of these loads it.
        Key::OutputModel => match biglinux_microphone::config::NoiseModel::parse(value) {
            Some(model) => settings.output_filter.noise_reduction.model = model,
            None => {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of dfn3, dpdfnet"
                )));
            }
        },
        Key::OutputIntensity => match fraction(value) {
            Some(part) => settings.output_filter.noise_reduction.strength = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::OutputChannels => {
            use biglinux_microphone::config::OutputChannelMode;
            settings.output_filter.channel_mode = match value {
                "stereo" => OutputChannelMode::Stereo,
                "mono" => OutputChannelMode::Mono,
                _ => {
                    return Set::Rejected(exit_with_error(&format!(
                        "set {name}: `{value}` is not stereo or mono"
                    )));
                }
            };
        }
        Key::OutputFilterNotice => match on_or_off(value) {
            Some(on) => settings.ui.output_filter_notice = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::OutputVoices => match on_or_off(value) {
            Some(on) => settings.output_filter.noise_reduction.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::Equalizer => match on_or_off(value) {
            Some(on) => settings.output_filter.equalizer.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // §77. The bands are the preset's, and the preset's name is kept beside them so
        // a screen can say which one is in force — the two are written together because
        // bands without a name read as "custom" and a name without its bands is a label
        // over somebody else's curve.
        Key::EqualizerPreset => {
            let Some(bands) = biglinux_microphone::config::eq_preset_bands(value) else {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of {}",
                    biglinux_microphone::config::eq_preset_ids().join(", ")
                )));
            };
            settings.output_filter.equalizer.bands = bands.to_vec();
            value.clone_into(&mut settings.output_filter.equalizer.preset);
            // Choosing a curve is asking to hear it (§37's own screen puts the preset
            // under the switch), and a preset that changed nothing audible would read as
            // a control that does not work.
            settings.output_filter.equalizer.enabled = true;
        }
        _ => return Set::Other,
    }
    Set::Applied
}

/// Advanced mic-chain sub-effects. Each is a direct field on the mic settings;
/// the graph is reconciled by the caller like every other key.
fn set_mic_effects(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        Key::Hpf => match on_or_off(value) {
            Some(on) => settings.hpf.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::Gate => match on_or_off(value) {
            Some(on) => settings.gate.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        // A 0..=100 slider onto the gate's own 0..=GATE_INTENSITY_MAX scale.
        Key::GateIntensity => match fraction(value) {
            Some(part) => {
                let max = f32::from(biglinux_microphone::config::GATE_INTENSITY_MAX);
                settings.gate.intensity = (part * max).round() as u8;
            }
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        Key::Compressor => match on_or_off(value) {
            Some(on) => settings.compressor.enabled = on,
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::CompressorIntensity => match fraction(value) {
            Some(part) => settings.compressor.intensity = part,
            None => return Set::Rejected(not_a_percentage(name, value)),
        },
        _ => return Set::Other,
    }
    Set::Applied
}

fn set_mic_equalizer(key: Key, name: &str, value: &str, settings: &mut AppSettings) -> Set {
    match key {
        // The microphone's own equalizer (settings.equalizer), distinct from the
        // output/playback one. This key is the *only* one that switches it on:
        // writing a curve or a preset used to enable it as a side effect, which
        // is how an equalizer nobody asked for ended up shaping every call.
        Key::MicEqualizer => match on_or_off(value) {
            Some(on) => {
                settings.equalizer.enabled = on;
                if on {
                    settings.mic_bypass = false;
                }
            }
            None => return Set::Rejected(not_a_switch(name, value)),
        },
        Key::MicEqPreset => {
            let Some(bands) = biglinux_microphone::config::eq_preset_bands(value) else {
                return Set::Rejected(exit_with_error(&format!(
                    "set {name}: `{value}` is not one of {}",
                    biglinux_microphone::config::eq_preset_ids().join(", ")
                )));
            };
            settings.equalizer.bands = bands.to_vec();
            value.clone_into(&mut settings.equalizer.preset);
        }
        // Ten comma-separated band gains from the graphic EQ's vertical sliders.
        // A hand-drawn curve is a custom preset by definition.
        Key::MicEqBands => match parse_eq_bands(name, value) {
            Ok(bands) => {
                settings.equalizer.bands = bands;
                "custom".clone_into(&mut settings.equalizer.preset);
            }
            Err(code) => return Set::Rejected(code),
        },
        _ => return Set::Other,
    }
    Set::Applied
}

fn parse_eq_bands(name: &str, value: &str) -> Result<Vec<f32>, ExitCode> {
    use biglinux_microphone::config::{EQ_BAND_COUNT, EQ_BAND_MAX, EQ_BAND_MIN};
    let parsed: Result<Vec<f32>, _> = value
        .split(',')
        .map(|part| part.trim().parse::<f32>())
        .collect();
    let Ok(bands) = parsed else {
        return Err(exit_with_error(&format!(
            "set {name}: `{value}` is not numbers"
        )));
    };
    if bands.len() != EQ_BAND_COUNT {
        return Err(exit_with_error(&format!(
            "set {name}: expected {EQ_BAND_COUNT} comma-separated gains"
        )));
    }
    if bands.iter().any(|band| !band.is_finite()) {
        return Err(exit_with_error(&format!(
            "set {name}: gains must be finite"
        )));
    }
    Ok(bands
        .iter()
        .map(|b| b.clamp(EQ_BAND_MIN, EQ_BAND_MAX))
        .collect())
}

fn on_or_off(value: &str) -> Option<bool> {
    match value {
        "on" | "true" | "1" => Some(true),
        "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// A percentage on the command line, as the 0.0..=1.0 the settings store.
///
/// Percent on the outside because that is what the surfaces show and what a
/// person types; a fraction on the inside because that is what every one of
/// these fields already holds.
fn fraction(value: &str) -> Option<f32> {
    let percent = value.parse::<f32>().ok()?;
    (0.0..=100.0).contains(&percent).then_some(percent / 100.0)
}

fn not_a_switch(name: &str, value: &str) -> ExitCode {
    exit_with_error(&format!("set {name}: `{value}` is not on or off"))
}

fn not_a_percentage(name: &str, value: &str) -> ExitCode {
    exit_with_error(&format!(
        "set {name}: `{value}` is not a percentage from 0 to 100"
    ))
}

/// One-line JSON for the window and the Plasma applet: saved settings, the
/// running endpoints, whether BigSound sends a program through its voice
/// filter (`output_enabled`) and whether BigSound is installed.
fn print_status() -> ExitCode {
    let settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let result = biglinux_microphone::services::reconcile::status(&settings);
    println!("{result}");
    ExitCode::SUCCESS
}

/// Query the current PipeWire nodes, then print and exit.
fn list_audio_apps() -> ExitCode {
    let mut collected = match current_streams() {
        Ok(streams) => streams,
        Err(error) => return exit_with_error(&format!("list-apps: {error}")),
    };

    collected.sort_by(|a, b| {
        a.application_name
            .cmp(&b.application_name)
            .then(a.node_id.cmp(&b.node_id))
    });
    print_streams(&collected);
    ExitCode::SUCCESS
}

/// What `apply` does, under the name the window's repair action runs.
fn repair() -> ExitCode {
    reconcile_saved()
}

fn print_streams(streams: &[biglinux_microphone::services::pipewire::AppStream]) {
    if streams.is_empty() {
        println!("no audio streams found");
        return;
    }
    println!(
        "{:>6}  {:<12}  {:<30}  TITLE",
        "NODE", "DIRECTION", "APPLICATION",
    );
    for s in streams {
        let dir = match s.direction {
            StreamDirection::Playback => "playback",
            StreamDirection::Capture => "capture",
        };
        let title = s.media_name.as_deref().unwrap_or("-");
        let app = if s.application_name.is_empty() {
            "(unnamed)"
        } else {
            s.application_name.as_str()
        };
        println!("{:>6}  {dir:<12}  {app:<30}  {title}", s.node_id);
    }
}

fn apply_settings(settings: &mut AppSettings) -> Result<(), String> {
    settings.save().map_err(|error| error.to_string())?;
    biglinux_microphone::services::reconcile::apply(settings);
    Ok(())
}

/// Start or stop the level daemon as the saved settings ask, then publish
/// the microphones' entries and the voice filter's.
fn reconcile_saved() -> ExitCode {
    published(reconcile_saved_locked())
}

fn reconcile_saved_locked() -> ExitCode {
    let _guard = match biglinux_microphone::config::storage::SettingsLock::acquire() {
        Ok(guard) => guard,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    match apply_settings(&mut settings) {
        Ok(()) => {
            println!("audio settings applied and verified");
            ExitCode::SUCCESS
        }
        Err(error) => exit_with_error(&error),
    }
}
