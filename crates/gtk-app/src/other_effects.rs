//! The warning, as the window opens, that another program changes the
//! system's sound too: JamesDSP or EasyEffects. Their effects add up with
//! BigSound's. A JamesDSP installed from the repositories can be removed
//! from the warning, through pamac's own review of the removal.

use crate::audio::{Audio, GraphFollower};
use crate::{show_error, silence, tr};
use big_gtk_kit::alert::Alert;
use big_os_kit::settings::config_home;
use bigsound_audio::Graph;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::PathBuf;
use std::rc::Rc;

/// The executable of the `jamesdsp` package.
const JAMESDSP_BINARY: &str = "/usr/bin/jamesdsp";
/// pamac's window that reviews installs and removals.
const PAMAC_INSTALLER: &str = "pamac-installer";
/// The entry, under the configuration folder, with which JamesDSP starts
/// itself at login.
const JAMESDSP_AUTOSTART: &str = "autostart/jdsp-gui.desktop";

/// A program that processes the sound beside BigSound.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Other {
    JamesDsp,
    EasyEffects,
}

impl Other {
    const ALL: [Other; 2] = [Other::JamesDsp, Other::EasyEffects];

    /// Its name, which no language translates.
    fn name(self) -> &'static str {
        match self {
            Other::JamesDsp => "JamesDSP",
            Other::EasyEffects => "EasyEffects",
        }
    }

    /// The `node.name` of the sink and of the source it makes.
    fn nodes(self) -> [&'static str; 2] {
        match self {
            Other::JamesDsp => ["jamesdsp_sink", "jamesdsp_source"],
            Other::EasyEffects => ["easyeffects_sink", "easyeffects_source"],
        }
    }

    /// The file whose presence keeps the warning about it from showing.
    fn quiet_file(self) -> PathBuf {
        let name = match self {
            Other::JamesDsp => "quiet-jamesdsp",
            Other::EasyEffects => "quiet-easyeffects",
        };
        config_home().join("bigsound").join(name)
    }
}

/// The programs of [`Other::ALL`] with a node in `graph`.
fn seen(graph: &Graph) -> Vec<Other> {
    Other::ALL
        .into_iter()
        .filter(|other| {
            graph
                .nodes()
                .any(|node| other.nodes().contains(&node.name.as_str()))
        })
        .collect()
}

/// Warn over `window`, one after another, about each program of
/// [`Other::ALL`] that the first described reading of `audio` shows, unless
/// the person asked not to be warned about it.
pub(crate) fn warn(window: &adw::ApplicationWindow, audio: &Audio) {
    let following: Rc<RefCell<Option<Rc<GraphFollower>>>> = Rc::default();
    let follower: Rc<GraphFollower> = Rc::new({
        let following = Rc::downgrade(&following);
        let window = window.downgrade();
        move |graph| {
            let Some(graph) = graph.filter(|graph| silence::described(graph)) else {
                return;
            };
            if let Some(following) = following.upgrade() {
                following.replace(None);
            }
            let mut others = seen(graph);
            others.retain(|other| !other.quiet_file().exists());
            if let Some(window) = window.upgrade() {
                warn_each(&window, others);
            }
        }
    });
    audio.follow(&follower);
    following.replace(Some(follower));
    window.connect_destroy(move |_| {
        following.replace(None);
    });
}

/// Warn about the first of `others`, then about the rest.
fn warn_each(window: &adw::ApplicationWindow, mut others: Vec<Other>) {
    if others.is_empty() {
        return;
    }
    let other = others.remove(0);
    let removable = other == Other::JamesDsp
        && glib::find_program_in_path(PAMAC_INSTALLER).is_some()
        && packaged_jamesdsp().next().is_some();
    let body = if removable {
        tr(
            "{program} also changes the sound of the system, so its effects add up with \
            BigSound's and BigSound may not sound as you set it. Turn {program} off while \
            you use BigSound, or remove it from the system.",
        )
    } else {
        tr(
            "{program} also changes the sound of the system, so its effects add up with \
            BigSound's and BigSound may not sound as you set it. Turn {program} off while \
            you use BigSound.",
        )
    };
    let alert = Alert::new(
        Some(window),
        Some(&tr("{program} is running").replace("{program}", other.name())),
        Some(&body.replace("{program}", other.name())),
    );
    alert.add_response("quiet", &tr("Don't warn again"));
    alert.add_response("close", &tr("Close"));
    if removable {
        alert.add_response("remove", &remove_title());
        alert.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    }
    alert.set_default_response(Some("close"));
    alert.set_close_response("close");
    let window = window.downgrade();
    alert.choose(move |response| {
        let Some(window) = window.upgrade() else {
            return;
        };
        match response.as_str() {
            "quiet" => {
                if let Err(error) =
                    big_os_kit::storage::atomic_write_private(&other.quiet_file(), b"")
                {
                    show_error(&window, &tr("Don't warn again"), &error.to_string());
                }
            }
            "remove" => remove_jamesdsp(&window),
            _ => {}
        }
        warn_each(&window, others);
    });
}

/// "Remove JamesDSP", in the person's language.
fn remove_title() -> String {
    tr("Remove {program}").replace("{program}", Other::JamesDsp.name())
}

/// This user's processes running [`JAMESDSP_BINARY`], each named by a
/// pidfd whose process is checked again once it is open, so the check holds
/// for the process the descriptor names.
fn packaged_jamesdsp() -> impl Iterator<Item = OwnedFd> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| runs_jamesdsp(*pid))
        .filter_map(|pid| {
            let process = big_os_kit::pidfd::open(pid).ok()?;
            runs_jamesdsp(pid).then_some(process)
        })
}

/// Whether the process `pid` runs [`JAMESDSP_BINARY`], or the copy an
/// update has since replaced.
fn runs_jamesdsp(pid: u32) -> bool {
    let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else {
        return false;
    };
    let exe = exe.as_os_str().as_encoded_bytes();
    exe.strip_suffix(b" (deleted)").unwrap_or(exe) == JAMESDSP_BINARY.as_bytes()
}

/// Remove the `jamesdsp` package through pamac's review; once it is gone,
/// stop JamesDSP and its start at login.
fn remove_jamesdsp(window: &adw::ApplicationWindow) {
    let mut running: Vec<_> = packaged_jamesdsp().collect();
    let argv = [PAMAC_INSTALLER, "--remove", "jamesdsp"].map(std::ffi::OsStr::new);
    let pamac = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        Ok(pamac) => pamac,
        Err(error) => {
            show_error(window, &remove_title(), error.message());
            return;
        }
    };
    // Closing the window while pamac reviews leaves the stop to come.
    let held = window.application().map(|application| application.hold());
    let window = window.downgrade();
    glib::spawn_future_local(async move {
        let _held = held;
        // pamac says itself why a removal failed or was cancelled, and its exit
        // status does not tell a cancelled review from an applied one.
        if pamac.wait_future().await.is_err() || !removed("jamesdsp").await {
            return;
        }
        // A JamesDSP started again during the review runs the deleted executable.
        running.extend(packaged_jamesdsp());
        let mut failures = Vec::new();
        for process in &running {
            match big_os_kit::pidfd::send_signal(process.as_fd(), libc::SIGTERM) {
                // Gone already is what was wanted.
                Err(error) if error.raw_os_error() == Some(libc::ESRCH) => {}
                Err(error) => failures.push(format!("JamesDSP: {error}")),
                Ok(()) => {}
            }
        }
        let autostart = config_home().join(JAMESDSP_AUTOSTART);
        match std::fs::remove_file(&autostart) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                failures.push(format!("{}: {error}", autostart.display()));
            }
            _ => {}
        }
        if failures.is_empty() {
            return;
        }
        let detail = failures.join("\n");
        match window.upgrade() {
            Some(window) => show_error(&window, &remove_title(), &detail),
            None => eprintln!("bigsound-app: after removing JamesDSP: {detail}"),
        }
    });
}

/// Whether pacman says `package` is not installed. Any other answer, or none,
/// counts as installed, so nothing is stopped on a guess.
async fn removed(package: &str) -> bool {
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_PIPE,
    );
    // pacman's own words, which a translation would change.
    launcher.setenv("LC_ALL", "C", true);
    let argv = ["pacman", "-Q", package].map(std::ffi::OsStr::new);
    let Ok(pacman) = launcher.spawn(&argv) else {
        return false;
    };
    let Ok((_, stderr)) = pacman.communicate_utf8_future(None).await else {
        return false;
    };
    !pacman.is_successful() && stderr.is_some_and(|text| text.contains("was not found"))
}

#[cfg(test)]
mod tests {
    use super::{Other, seen};
    use bigsound_audio::{Graph, Node};

    /// The sink or source each program makes tells that it runs; a node of
    /// another program, or one whose name only starts like theirs, does not.
    #[test]
    fn running_programs_found_by_their_nodes() {
        let cases: [(&[&str], &[Other]); 5] = [
            (&[], &[]),
            (&["alsa_output.pci-0000_00_1f.3.analog-stereo"], &[]),
            (&["jamesdsp_sink", "jamesdsp_source"], &[Other::JamesDsp]),
            (&["easyeffects_source"], &[Other::EasyEffects]),
            (
                &["easyeffects_sink", "jamesdsp_sink", "jamesdsp_sink_old"],
                &[Other::JamesDsp, Other::EasyEffects],
            ),
        ];
        for (names, expected) in cases {
            let mut graph = Graph::default();
            for (id, name) in (1..).zip(names) {
                graph.upsert_node(Node {
                    id,
                    name: (*name).into(),
                    label: (*name).into(),
                    described: true,
                    ..Node::default()
                });
            }
            assert_eq!(seen(&graph), expected, "{names:?}");
        }
    }
}
