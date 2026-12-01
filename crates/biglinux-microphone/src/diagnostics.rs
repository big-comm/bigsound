//! End-to-end diagnostic for the noise-reduction stack.
//!
//! `doctor` probes every layer the GUI toggle relies on (LADSPA
//! plugins on disk, PipeWire daemon, WirePlumber, what BigSound's script
//! tells of the microphone, the echo canceler and the Voice filter) and
//! prints a numbered report.
//! Exit code = number of failed checks (0 = all green) so scripts can
//! branch on it.
//!
//! Kept out of the CLI binary itself so it can be reused from other
//! tools (a future GUI "diagnostics" pane, integration tests, packaging
//! smoke checks) without depending on the binary target.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use big_os_kit::subprocess::{BigSubprocessOutputMode, BigSubprocessSpec};

use crate::config::{AppSettings, NoiseModel};
use crate::pipeline;
use crate::services::pipewire::has_capture_consumer;
use bigsound_core::metadata::{CANCELER, CLEANING, ECHO_CANCEL, Hosted, VOICE_FILTER};

const EC_NODE_TAG: &str = "\"echo-cancel-source\"";
const WP_PACKAGED_LUA: &str = "/usr/share/wireplumber/scripts/biglinux/echo-cancel-routing.lua";
const WP_USER_LUA_RELATIVE: &str =
    ".local/share/wireplumber/scripts/biglinux/echo-cancel-routing.lua";

/// Where WirePlumber loads a user-local override of the AEC routing
/// script from. Anything in this path silently shadows the packaged
/// copy and is the single most common reason fresh package updates do
/// nothing on a developer's machine.
#[must_use]
pub fn user_local_wp_script_override() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let path = PathBuf::from(home).join(WP_USER_LUA_RELATIVE);
    if path.is_file() { Some(path) } else { None }
}

/// Run every probe; failure when any check failed.
pub fn doctor() -> ExitCode {
    let mut report = Report::default();
    let settings = AppSettings::load_strict();
    println!(
        "biglinux-microphone-cli doctor {}\n",
        env!("CARGO_PKG_VERSION")
    );

    check_ladspa_plugins(&mut report);
    check_runtime_daemons(&mut report);
    match &settings {
        Ok(settings) => check_microphone(&mut report, settings),
        Err(error) => report.check(
            "settings readable",
            false,
            &format!("{}: {error}", crate::config::settings_file().display()),
        ),
    }
    check_echo_cancel(&mut report);
    check_voice_filter(&mut report);
    check_wireplumber_script(&mut report);

    println!();
    if report.failed == 0 {
        println!("doctor: all green");
        ExitCode::SUCCESS
    } else {
        println!(
            "doctor: {} check(s) failed: fix the FAIL lines above before \
             toggling from the GUI",
            report.failed,
        );
        ExitCode::FAILURE
    }
}

#[derive(Default)]
struct Report {
    failed: u8,
}

impl Report {
    fn check(&mut self, label: &str, ok: bool, detail: &str) {
        let mark = if ok { "ok " } else { "FAIL" };
        println!("[{mark}] {label}: {detail}");
        if !ok {
            self.failed = self.failed.saturating_add(1);
        }
    }
}

fn check_ladspa_plugins(report: &mut Report) {
    for model in NoiseModel::ALL {
        let (path, _label) = model.plugin_and_label();
        report.check(&format!("{model:?} plugin"), Path::new(path).exists(), path);
    }
}

fn check_runtime_daemons(report: &mut Report) {
    report.check(
        "PipeWire daemon",
        command_succeeds("/usr/bin/pw-cli", &["info", "0"]),
        "pw-cli info 0",
    );
    report.check(
        "WirePlumber",
        command_succeeds("/usr/bin/wpctl", &["status"]),
        "wpctl status",
    );
}

/// Judge `module`, which BigSound's WirePlumber script hosts as `name` for
/// the mirror's `request`, by what it tells in `key`: a fault or a failed
/// load fails, anything else left out is no failure. Whether it is loaded,
/// when what it tells reads.
fn check_hosted(
    report: &mut Report,
    key: &str,
    (name, request, module): (&str, &str, &str),
) -> Option<bool> {
    let told = bigsound_core::sound::read_runtime(crate::services::mirror::IDENTITY)
        .ok()
        .flatten()
        .and_then(|runtime| Hosted::told(&runtime, key));
    let Some(told) = told else {
        report.check(
            &format!("{name} told by WirePlumber"),
            false,
            &format!("pw-metadata -n bigsound 0 {key}"),
        );
        return None;
    };
    match (told.loaded, told.reason.as_str()) {
        (false, "fault") => report.check(
            &format!("{name} not refused by a fault"),
            false,
            &format!(
                "{} marked failed: bigsound reset-faults",
                told.fault.as_deref().unwrap_or("a plugin")
            ),
        ),
        (false, "failed") => report.check(
            &format!("{name} loads"),
            false,
            &format!("WirePlumber could not load {module}: journalctl --user -u wireplumber"),
        ),
        (false, reason) => println!("[skip] {request}: not loaded ({reason})"),
        (true, _) => {}
    }
    Some(told.loaded)
}

/// Judge the canceler by what BigSound's WirePlumber script tells in
/// `canceler`: left out by the mode or the output is no failure.
fn check_echo_cancel(report: &mut Report) {
    let module = (
        "echo canceler",
        ECHO_CANCEL,
        "libpipewire-module-echo-cancel",
    );
    if check_hosted(report, CANCELER, module) == Some(true) {
        check_loaded_canceler(report);
    }
}

/// Judge the Voice filter by what BigSound's WirePlumber script tells in
/// `cleaning`: nothing chosen or the switch off is no failure.
fn check_voice_filter(report: &mut Report) {
    let module = (
        "Voice filter",
        VOICE_FILTER,
        "libpipewire-module-filter-chain",
    );
    check_hosted(report, CLEANING, module);
}

fn check_loaded_canceler(report: &mut Report) {
    let graph_dump = crate::services::pipewire::graph_nodes_dump();
    report.check(
        "echo-cancel-source node visible",
        graph_dump.contains(EC_NODE_TAG),
        "pw-cli ls Node | grep echo-cancel-source",
    );

    let link_dump = BigSubprocessSpec::builder()
        .program("/usr/bin/pw-link")
        .arg("-l")
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list(["/usr/bin/pw-link"])
        .unix_process_group(true)
        .build()
        .run()
        .ok()
        .filter(|o| !o.stdout_truncated)
        .map_or_default(|o| o.stdout_lossy());
    match aec_reference_state(&link_dump) {
        AecReference::Linked => report.check(
            "AEC reference linked to physical ALSA sink",
            true,
            "pw-link -l | grep -A1 echo-cancel-sink",
        ),
        AecReference::NothingPlaying => println!(
            "[skip] AEC reference: nothing is playing, so there is no speaker \
             signal to cancel yet"
        ),
        AecReference::NothingRecording => println!(
            "[skip] AEC reference: no application is recording, and the routing \
             hook keeps the reference unlinked until one is"
        ),
        AecReference::Missing => report.check(
            "AEC reference linked to physical ALSA sink",
            false,
            "pw-link -l | grep -A1 echo-cancel-sink",
        ),
    }
}

/// What the graph says about the canceler's reference signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AecReference {
    /// A physical sink's monitor feeds `echo-cancel-sink`.
    Linked,
    /// No application is playing, so WirePlumber has no reference to route.
    NothingPlaying,
    /// Nothing is recording, so the routing hook's own gate keeps the
    /// reference unlinked on purpose.
    NothingRecording,
    /// Something is playing, something is recording, and the reference is
    /// still absent.
    Missing,
}

/// Decide from a `pw-link -l` dump alone, so the rule can be tested.
///
/// Requiring the reference unconditionally made `doctor` fail on an idle
/// desktop (observed on the maintainer's workstation: every check green except
/// this one, exit code 1), and a diagnostic that cries wolf is one people learn
/// to ignore. The reference only exists while something plays.
fn aec_reference_state(link_dump: &str) -> AecReference {
    let lines: Vec<&str> = link_dump.lines().collect();
    let monitor_into_sink = lines.iter().enumerate().any(|(index, line)| {
        line.contains("alsa_output.")
            && line.contains(":monitor_")
            && lines
                .get(index + 1)
                .is_some_and(|next| next.contains("echo-cancel-sink:input_"))
    });
    let sink_from_monitor = lines.iter().enumerate().any(|(index, line)| {
        line.contains("echo-cancel-sink:input_")
            && lines.iter().skip(index + 1).take(8).any(|next| {
                next.contains("|<-") && next.contains("alsa_output.") && next.contains(":monitor_")
            })
    });
    if monitor_into_sink || sink_from_monitor {
        return AecReference::Linked;
    }
    // A running playback stream shows up as a link into the sink's own
    // playback ports; without one there is nothing for the canceler to hear.
    let playback_running = lines
        .iter()
        .any(|line| line.contains("alsa_output.") && line.contains(":playback_"));
    if !playback_running {
        return AecReference::NothingPlaying;
    }
    // The routing hook unlinks the reference tap whenever no application is
    // recording, so that playing music does not drag the physical microphone
    // into RUNNING. Demanding the link while that gate is closed made `doctor`
    // fail on a desktop that was working correctly, observed here with a
    // browser playing and nothing recording, and green the moment a recorder
    // appeared.
    if !has_capture_consumer(&lines) {
        return AecReference::NothingRecording;
    }
    AecReference::Missing
}

/// Detect a stale `~/.local/share/wireplumber/scripts/biglinux/` copy
/// that masks the packaged routing hook. WirePlumber's base-dirs
/// lookup picks the user copy first, so a stale copy here prevents the
/// packaged script installed by pacman from running.
fn check_wireplumber_script(report: &mut Report) {
    let packaged = Path::new(WP_PACKAGED_LUA).exists();
    let user_copy = user_local_wp_script_override();
    // scripts/install.sh puts the only copy in the user's folder.
    if !packaged && let Some(path) = &user_copy {
        report.check(
            "AEC routing script installed",
            true,
            &path.display().to_string(),
        );
        return;
    }
    report.check(
        "packaged AEC routing script installed",
        packaged,
        WP_PACKAGED_LUA,
    );

    if let Some(override_path) = user_copy {
        let read = |path: &Path| big_os_kit::file_io::read_bounded(path, 512 * 1024);
        let same = match (read(Path::new(WP_PACKAGED_LUA)), read(&override_path)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if same {
            println!(
                "[warn] WirePlumber script override at {} matches the packaged copy, \
                 harmless but redundant; consider removing it",
                override_path.display(),
            );
        } else {
            report.check(
                "no stale WirePlumber script override",
                false,
                &format!(
                    "{} shadows {}: delete the override so package updates apply",
                    override_path.display(),
                    WP_PACKAGED_LUA,
                ),
            );
        }
    }
}

/// The filters run in the microphone's own converter, which BigSound's
/// script tells of in `capturing`; a microphone without them is right while
/// the settings ask for none.
fn check_microphone(report: &mut Report, settings: &AppSettings) {
    if pipeline::capture::filter_wanted(&settings.runtime_settings()) {
        let microphone = crate::services::pipewire::graph_snapshot()
            .ok()
            .and_then(|graph| crate::services::microphone::selected_source_name(&graph));
        report.check(
            "microphone in use plays the filters",
            microphone
                .as_deref()
                .is_some_and(crate::services::mirror::voice_graph_on),
            "bigsound status (the microphone lines)",
        );
    }
}

/// Run a command purely for its exit status. Shared with the startup
/// health probe so the banner and `doctor` cannot disagree about whether
/// the same check passed.
pub(crate) fn command_succeeds(cmd: &str, args: &[&str]) -> bool {
    BigSubprocessSpec::builder()
        .program(cmd)
        .args(args.iter().copied())
        .stdout(BigSubprocessOutputMode::Null)
        .stderr(BigSubprocessOutputMode::Null)
        .allow_list([cmd])
        .unix_process_group(true)
        .build()
        .run()
        .is_ok_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::{AecReference, aec_reference_state};

    const MONITOR_LINKED: &str = "\
alsa_output.pci-0000_00_1f.3.analog-stereo:monitor_FL
  |-> echo-cancel-sink:input_FL
alsa_output.pci-0000_00_1f.3.analog-stereo:playback_FL
  |<- Firefox:output_FL
";

    const PLAYING_WITHOUT_REFERENCE: &str = "\
alsa_output.pci-0000_00_1f.3.analog-stereo:playback_FL
  |<- Firefox:output_FL
echo-cancel-sink:input_FL
echo-cancel-source:capture_MONO
  |-> pw-record:input_FL
";

    /// The state observed on the maintainer's desktop: a browser playing,
    /// nothing recording, and the routing hook holding the reference open.
    const PLAYING_WITHOUT_A_RECORDER: &str = "\
alsa_output.pci-0000_00_1f.3.analog-stereo:playback_FL
  |<- Google Chrome:output_FL
alsa_input.usb-AKG:capture_AUX0
  |-> echo-cancel-capture:input_FL
echo-cancel-source:capture_MONO
";

    const IDLE_DESKTOP: &str = "\
alsa_input.usb-AKG:capture_AUX0
  |-> echo-cancel-capture:input_FL
echo-cancel-source:capture_MONO
";

    #[test]
    fn reference_linked_from_either_direction() {
        assert_eq!(aec_reference_state(MONITOR_LINKED), AecReference::Linked);
        let reversed = "\
echo-cancel-sink:input_FL
  |<- alsa_output.pci-0000_00_1f.3.analog-stereo:monitor_FL
";
        assert_eq!(aec_reference_state(reversed), AecReference::Linked);
    }

    #[test]
    fn missing_reference_fails_only_during_playback() {
        assert_eq!(
            aec_reference_state(PLAYING_WITHOUT_REFERENCE),
            AecReference::Missing
        );
        assert_eq!(
            aec_reference_state(IDLE_DESKTOP),
            AecReference::NothingPlaying
        );
        assert_eq!(aec_reference_state(""), AecReference::NothingPlaying);
    }

    #[test]
    fn refused_reference_never_demanded() {
        assert_eq!(
            aec_reference_state(PLAYING_WITHOUT_A_RECORDER),
            AecReference::NothingRecording
        );
    }
}
