//! CLI entry point (`biglinux-microphone-cli`): its commands, exit statuses
//! and keys are in `docs/microphone/cli.md`.
#![warn(clippy::pedantic)]
#![allow(
    clippy::module_name_repetitions,
    clippy::must_use_candidate,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::doc_markdown,
    clippy::wildcard_imports,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::option_if_let_else,
    clippy::needless_pass_by_value,
    clippy::too_many_lines,
    clippy::struct_excessive_bools,
    clippy::fn_params_excessive_bools,
    clippy::float_cmp,
    reason = "pedantic lints that only restate how the engine casts samples and names modules"
)]
#![warn(
    clippy::rc_buffer,
    clippy::rc_mutex,
    clippy::verbose_file_reads,
    clippy::unseparated_literal_suffix,
    clippy::ptr_as_ptr,
    trivial_numeric_casts
)]
#![deny(clippy::not_unsafe_ptr_arg_deref)]

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use biglinux_microphone::config::{AppSettings, MicrophoneChain, shared_view};
use biglinux_microphone::pipeline;
use biglinux_microphone::services::pipewire::{AGC_UNIT, recover_capture, snapshot_sources};
use biglinux_microphone::services::{listen_back, mirror, voice_print};
use bigsound_core::microphone_chains::{EXIT_BUSY, EXIT_UNPUBLISHED};

#[path = "cli/keys.rs"]
mod keys;
use keys::{Key, named_pairs, set_key};
#[path = "cli/voice_print.rs"]
mod voice_print_words;

/// Subcommand parsed from `argv[1]`. Keeping the dispatch in an enum
/// (rather than a 16-arm string match) lets `clippy::match_same_arms`
/// stay strict and gives a single source of truth for `print_help`.
#[derive(Debug, Clone, Copy)]
enum Cmd {
    Help,
    Settings,
    Apply,
    Calibrate,
    LevelRange,
    ListenBack,
    Profile,
    Autostart,
    Agc,
    Set,
    Show,
    Render,
    Microphone,
    VoicePrint,
    Status,
    Doctor,
    Models,
}

impl Cmd {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "--help" | "-h" | "help" => Self::Help,
            "settings" => Self::Settings,
            "apply" => Self::Apply,
            "calibrate" => Self::Calibrate,
            "level-range" => Self::LevelRange,
            "listen-back" => Self::ListenBack,
            "profile" => Self::Profile,
            "autostart" => Self::Autostart,
            "agc" => Self::Agc,
            "set" => Self::Set,
            "show" => Self::Show,
            "render" => Self::Render,
            "microphone" => Self::Microphone,
            "voice-print" => Self::VoicePrint,
            "status" => Self::Status,
            "doctor" => Self::Doctor,
            "models" => Self::Models,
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
            Self::Calibrate => published(calibrate(args.next(), args.next())),
            Self::LevelRange => published(level_range(&args.collect::<Vec<_>>())),
            Self::ListenBack => listen_back(args.next()),
            Self::Profile => profile(args.next(), args.next()),
            Self::Autostart => autostart(),
            Self::Agc => biglinux_microphone::agc::run(),
            Self::Set => published(set_settings(&args.collect::<Vec<_>>())),
            Self::Show => show_shared(),
            Self::Render => render_shared(&args.collect::<Vec<_>>()),
            Self::Microphone => microphone(args.next(), args.collect()),
            Self::VoicePrint => {
                let verb = args.next();
                voice_print_words::voice_print(verb.as_deref(), &args.collect::<Vec<_>>())
            }
            Self::Status => print_status(),
            Self::Doctor => biglinux_microphone::diagnostics::doctor(),
            Self::Models => print_models(),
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
    profile list|save <name>|apply <name>|delete <name>
                    Scenarios: a whole set of preferences under a name. A
                    scenario remembers the microphone it wants but never a
                    calibration, which is a measurement rather than a choice
    models          Print one JSON row per noise model: plugin, label,
                    sample rate and whether that plugin is installed
    autostart       Retire what older releases left, then apply (runs at
                    each start of WirePlumber via the systemd user unit)
    agc             Internal: the level daemon biglinux-microphone-agc.service
                    runs while a microphone has a range
    show            Print, as one JSON object, the settings every microphone
                    without its own chain follows, in the words set takes:
                    mic, echo, voice-gate of the model chosen,
                    voice-sensitivity and the chain as microphone show
                    prints it; dfn3-tuned says whether DFN3 is chosen with
                    dfn-snr-gate, dfn-post-filter or dfn-startup-mute off
                    its default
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
                    model, mic-intensity, only-my-voice, compressor,
                    compressor-intensity, deesser, deesser-intensity,
                    mic-equalizer, mic-eq-preset, mic-eq-bands, as set
                    takes them
    microphone reset <key>
                    The microphone follows these settings again
    voice-print show
                    Print, as one JSON object, whether only-my-voice can be
                    turned on here: installed (the voxlock-native package),
                    realtime with cpu_seconds_per_minute, the CPU seconds one
                    thread takes per minute of audio, against realtime_limit,
                    and voice (one is recorded). The first call after the
                    package is installed or updated measures for a few
                    seconds; error says why a measurement did not run
    voice-print record <microphone>
                    Record the voice VoxLock keeps from the microphone whose
                    node.name is <microphone>, without its filters, until it
                    holds 6 s of voice or 20 s passed, and save it for the
                    owner alone. Prints one JSON line per step: preparing,
                    listening (voice_seconds of wanted_seconds,
                    elapsed_seconds of limit_seconds, too_quiet) twice a
                    second, then saved or failed with its cause. Under 3 s
                    of voice fails as voice-too-short (exit code 13);
                    SIGTERM or standard input closing cancels (14). Either
                    way the voice is as it was
    voice-print delete
                    Remove the recorded voice; the chains with only-my-voice
                    on, the shared one and each microphone's own, turn it
                    off first
    set <key> <value> [<key> <value>]...
                    Set named settings and apply, all or none. On/off keys: mic,
                    denoiser, only-my-voice, output-voices, equalizer. echo
                    takes auto, on or off. Percentage keys, 0 to 100: mic-intensity,
                    silence-gate, compressor-intensity, deesser-intensity. model takes dfn3 or dpdfnet.
                    only-my-voice on runs VoxLock, which keeps the one voice
                    recorded for it and removes other voices, after the noise
                    filter or alone while it is off; refused with exit code 10
                    without the voxlock-native package, 11 on a computer that
                    does not run it in real time, 12 before a voice is
                    recorded, see voice-print. voice-gate is on/off for the chosen model and
                    voice-gate-depth takes 1 to 60 dB, voice-sensitivity
                    1 (keeps quiet voices) to 5 (mutes more noise).
                    silence-curve takes 10 dB values separated by commas,
                    or off. DFN3's tuning: dfn-post-filter 0 to 1,
                    dfn-snr-gate -40 to 0 dB or auto, dfn-startup-mute
                    0 to 1000 ms. On/off keys: compressor, deesser,
                    mic-equalizer, the echo canceler's experimental
                    echo-async-delay, echo-track-delay, echo-hb-guard and
                    echo-reference-bypass, and output-filter-notice.
                    mic-eq-preset (mic) and eq-preset (output) take a
                    preset's name; another word is refused with the names.
                    mic-eq-bands takes 10 dB values separated by commas.
                    BigSound's voice filter keeps its own output-model,
                    output-intensity (0 to 100) and output-channels
                    (stereo or mono); they apply without disconnecting
                    the programs playing into it.
    status          Print one-line JSON with current enable flags
    doctor          Run end-to-end diagnostics (use this when the GUI
                    toggle does nothing on a freshly-installed system)
    help            Show this message

EXIT STATUS:
    0               Done
    1               Refused or failed; the line on standard error says why
    10 to 14        As set only-my-voice on and voice-print record name them
    15              Another program is changing the settings: nothing
                    changed, try again
    16              The settings are saved, but the microphones do not
                    follow them yet; apply publishes them again
    17              The settings file cannot be read: nothing changed;
                    mend the file or move it away",
        version = env!("CARGO_PKG_VERSION"),
    );
}

fn dump_settings() -> ExitCode {
    let s = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return settings_unreadable(&error),
    };
    match serde_json::to_string_pretty(&s) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => exit_with_error(&format!("serialize settings: {e}")),
    }
}

/// Publish the microphones' entries after a command that saved and ended
/// with `code`, once the settings' lock is released, so the two locks never
/// nest; a failed command saved nothing and keeps its `code`.
fn published(code: ExitCode) -> ExitCode {
    if code != ExitCode::SUCCESS {
        return code;
    }
    reported(
        code,
        biglinux_microphone::services::mirror::publish_mirror(),
    )
}

/// `code`, unless `publish` failed: then [`EXIT_UNPUBLISHED`].
fn reported(code: ExitCode, publish: Result<(), bigsound_core::Error>) -> ExitCode {
    match publish {
        Ok(()) => code,
        Err(error) => exit_with(
            EXIT_UNPUBLISHED,
            &format!(
                "the microphone settings are saved, but the microphones do not follow them yet: {error}"
            ),
        ),
    }
}

/// The exit code of `error`, which may be a lock's: [`EXIT_BUSY`] while
/// another program holds the settings' lock or BigSound's, else 1.
fn exit_code_of(error: &std::io::Error) -> u8 {
    if error.kind() == std::io::ErrorKind::WouldBlock {
        EXIT_BUSY
    } else {
        1
    }
}

/// `error` on the error line, with its [`exit_code_of`].
fn io_failed(error: &std::io::Error) -> ExitCode {
    exit_with(exit_code_of(error), &error.to_string())
}

/// Exit status of a settings file that cannot be read: no retry mends it, so
/// the reconcile unit lists it in `RestartPreventExitStatus=`.
const EXIT_SETTINGS_UNREADABLE: u8 = 17;

/// `error` from [`AppSettings::load_strict`], with
/// [`EXIT_SETTINGS_UNREADABLE`] when the file is damaged.
fn settings_unreadable(error: &std::io::Error) -> ExitCode {
    if error.kind() == std::io::ErrorKind::InvalidData {
        exit_with(EXIT_SETTINGS_UNREADABLE, &error.to_string())
    } else {
        exit_with_error(&error.to_string())
    }
}

fn exit_with_error(message: &str) -> ExitCode {
    exit_with(1, message)
}

/// `message` on the error line and exit code `code`, for a cause a caller
/// tells apart from the other failures, which exit with 1.
fn exit_with(code: u8, message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(code)
}

/// How long `autostart`, which its unit runs as WirePlumber starts, waits
/// for WirePlumber to create BigSound's metadata.
const STARTUP_PATIENCE: Duration = Duration::from_secs(10);

/// Reconcile the live PipeWire graph with whatever `settings.json`
/// currently asks for. Called by the systemd user unit on login and
/// available manually for `biglinux-microphone-cli autostart`.
fn autostart() -> ExitCode {
    pipeline::purge_legacy_files();
    // Before reconciling a chain, make sure there is something to put in it: a
    // saved card profile the device does not offer leaves a machine with no
    // capture source at all, and that survives every reboot until somebody
    // notices the picker is empty.
    recover_capture();
    let code = reconcile_saved_locked();
    // A failed reconcile keeps its status, which the unit reads: the mirror
    // reads the same settings and would only fail with them.
    if code != ExitCode::SUCCESS {
        return code;
    }
    reported(
        code,
        biglinux_microphone::services::mirror::publish_mirror_within(STARTUP_PATIENCE),
    )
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
            let settings = match AppSettings::load_strict() {
                Ok(settings) => settings,
                Err(error) => return settings_unreadable(&error),
            };
            match serde_json::to_string(&profiles::list(&settings)) {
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
            Err(error) => io_failed(&error),
        }),
        ("apply", Some(name)) => published(match profiles::apply(&name) {
            Ok(applied) => {
                println!("{}", serde_json::to_string(&applied).unwrap_or_default());
                ExitCode::SUCCESS
            }
            Err(error) => io_failed(&error),
        }),
        ("delete", Some(name)) => published(match profiles::delete(&name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => io_failed(&error),
        }),
        ("save" | "apply" | "delete", None) => {
            exit_with_error(&format!("profile {verb}: needs a name"))
        }
        _ => exit_with_error("profile: use list, save, apply or delete"),
    }
}

/// How long a pass may run before it gives up on hearing anybody. Long enough to
/// say a sentence, short enough that nobody wonders whether it is stuck.
const CALIBRATION_SECONDS: f64 = 8.0;

/// Set by SIGTERM or SIGINT once [`catch_termination`] ran: a command that watches it ends
/// cleanly, putting back what it changed, instead of dying.
static TERMINATED: AtomicBool = AtomicBool::new(false);

extern "C" fn terminated(_signal: libc::c_int) {
    TERMINATED.store(true, Ordering::Relaxed);
}

/// Make SIGTERM, and SIGINT from Ctrl+C in a terminal, set [`TERMINATED`]
/// instead of killing the command.
fn catch_termination() -> &'static AtomicBool {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic, which is
        // async-signal-safe, and it is a valid `extern "C" fn(c_int)` for the
        // life of the program.
        unsafe {
            libc::signal(
                signal,
                terminated as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
    }
    &TERMINATED
}

/// Level this microphone while the person speaks, and write down where it landed.
///
/// Every pass is the same measurement; only what is done with the number
/// differs. `quick` is the first one: it sets the everyday volume and forgets
/// any window an earlier round left behind. `position` is the same person
/// speaking from somewhere else, and all it does is widen the window to hold
/// that place too. That is all the level daemon needs, since it only ever
/// asks where this microphone is quietest and where it is loudest.
/// `microphone`, a `node.name`, levels that microphone instead of the default.
fn calibrate(pass: Option<String>, microphone: Option<String>) -> ExitCode {
    let pass = pass.unwrap_or_else(|| "quick".into());
    if !matches!(pass.as_str(), "quick" | "position") {
        return exit_with_error(&format!(
            "calibrate: unknown pass `{pass}`. Use quick or position"
        ));
    }
    // Each tenth of a second of speech heard, as a line the window fills
    // its bar from.
    let told = std::cell::Cell::new(0.0);
    let heard = |seconds: f64| {
        let tenths = (seconds * 10.0).floor() / 10.0;
        if tenths > told.get() {
            told.set(tenths);
            let wanted = biglinux_microphone::agc::WANTED_VOICE_S;
            println!(
                "{}",
                serde_json::json!({"step": "listening", "voice_seconds": tenths.min(wanted), "wanted_seconds": wanted})
            );
        }
    };
    let completed = match biglinux_microphone::agc::calibrate_held(
        CALIBRATION_SECONDS,
        microphone.as_deref(),
        catch_termination(),
        &heard,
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
            return exit_with(
                exit_code_of(&error),
                &format!(
                    "calibration settings were not saved: {error}; microphone volume may already have changed"
                ),
            );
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
) -> Result<
    (
        biglinux_microphone::config::storage::SettingsLock,
        AppSettings,
    ),
    std::io::Error,
> {
    let lock = biglinux_microphone::config::storage::SettingsLock::acquire()?;
    let mut settings = AppSettings::load_strict()?;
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
    settings.save()?;
    Ok((lock, settings))
}

/// Start the level daemon while some microphone has a window for it to work
/// inside, and stop it otherwise; a failure is only a warning, as the
/// settings are saved.
fn run_level_daemon(settings: &AppSettings) {
    let wanted = settings.mic_calibration.any_window();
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
            // The usage writes them `<low%> <high%>`: the sign may come along.
            let percent = |word: &str| word.trim_suffix('%').parse::<f32>();
            let (Ok(low), Ok(high)) = (percent(low), percent(high)) else {
                return exit_with_error("level-range: two percentages, for example `150 210`");
            };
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
        Err(error) => return io_failed(&error),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return settings_unreadable(&error),
    };
    let entry = settings.mic_calibration.devices.entry(device).or_default();
    if let Some((low, high)) = bounds {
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
    match listen_back::play_back(&microphone, catch_termination()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => exit_with_error(&format!("listen-back: {error}")),
    }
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
    // Judged on scratch settings before the lock: the first check of Only
    // my voice after VoxLock's package changed measures it for seconds,
    // which would hold every other writer of the settings back.
    let mut scratch = AppSettings::default();
    if let Err(code) = set_keys(&sets, &mut scratch) {
        return code;
    }
    let _settings_lock = match biglinux_microphone::config::storage::SettingsLock::acquire() {
        Ok(lock) => lock,
        Err(error) => return io_failed(&error),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return settings_unreadable(&error),
    };
    if let Err(code) = set_keys(&sets, &mut settings) {
        return code;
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
        Err(error) => return settings_unreadable(&error),
    };
    match serde_json::to_string(&shared_view(&settings)) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => exit_with_error(&format!("serialize the settings: {e}")),
    }
}

/// Write every pair of `sets` into `settings`; the code of the first refused.
fn set_keys(sets: &[(Key, &str, &str)], settings: &mut AppSettings) -> Result<(), ExitCode> {
    for (key, name, value) in sets {
        set_key(*key, name, value, settings)?;
    }
    Ok(())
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
        Err(error) => return settings_unreadable(&error),
    };
    if let Err(code) = set_keys(&sets, &mut settings) {
        return code;
    }
    println!(
        "{}",
        pipeline::capture::every_microphone(&settings, voice_print::missing())
    );
    ExitCode::SUCCESS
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
                    println!(
                        "{}",
                        pipeline::capture::every_microphone(&settings, voice_print::missing())
                    );
                })
            }
        }
        _ => return exit_with_error(usage),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error @ bigsound_core::Error::Busy { .. }) => {
            exit_with(EXIT_BUSY, &format!("microphone {key}: {error}"))
        }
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
        Err(error) => return settings_unreadable(&error),
    };
    let chains = match bigsound_core::state_files::microphone_chains_strict() {
        Ok(chains) => chains,
        Err(error) => return exit_with_error(&error.to_string()),
    };
    let mut shown = std::collections::BTreeMap::new();
    for key in keys {
        match mirror::microphone_settings(&settings, &chains, key) {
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
        Err(e) => exit_with_error(&format!("serialize the chains: {e}")),
    }
}

/// One-line JSON for the Plasma applet: saved settings, the
/// running endpoints, whether BigSound sends a program through its voice
/// filter (`output_enabled`) and whether BigSound is installed.
fn print_status() -> ExitCode {
    let settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return settings_unreadable(&error),
    };
    let result = biglinux_microphone::services::reconcile::status(&settings);
    println!("{result}");
    ExitCode::SUCCESS
}

fn apply_settings(settings: &mut AppSettings) -> Result<(), String> {
    settings.save().map_err(|error| error.to_string())?;
    run_level_daemon(settings);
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
        Err(error) => return io_failed(&error),
    };
    let mut settings = match AppSettings::load_strict() {
        Ok(settings) => settings,
        Err(error) => return settings_unreadable(&error),
    };
    match apply_settings(&mut settings) {
        Ok(()) => {
            println!("audio settings applied");
            ExitCode::SUCCESS
        }
        Err(error) => exit_with_error(&error),
    }
}
