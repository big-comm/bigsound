//! Só a minha voz, the noise model VoxLock that keeps only the voice the
//! person recorded: whether this computer can use it, and choosing it on
//! Falar or in a microphone's ⌄ on Microfones.
use crate::tr;
use bigsound_core::microphone_chains::{self, VoicePrint};
use gtk::gio;
use gtk::prelude::*;

/// Whether VoxLock can be chosen here, asked off the main loop: the first
/// time after the plugin changes takes seconds.
pub(crate) async fn standing() -> Result<VoicePrint, String> {
    match gio::spawn_blocking(microphone_chains::voice_print).await {
        Ok(read) => read.map_err(|error| error.to_string()),
        Err(_) => Err(tr("The check stopped unexpectedly")),
    }
}

/// Why Só a minha voz cannot be chosen, after "Só a minha voz:"; `None`
/// once this computer can use it, recorded voice or not.
pub(crate) fn unavailable(standing: &Result<VoicePrint, String>) -> Option<String> {
    match standing {
        Err(cause) => Some(tr("Could not check this computer: {cause}").replace("{cause}", cause)),
        Ok(standing) if !standing.installed => Some(tr("Not installed")),
        Ok(standing) if standing.realtime == Some(true) => None,
        Ok(VoicePrint {
            error: Some(error), ..
        }) => Some(tr("Could not measure this computer: {error}").replace("{error}", error)),
        Ok(_) => Some(tr(
            "This computer cannot use this without delaying the sound",
        )),
    }
}

/// The line that says why Só a minha voz cannot be chosen: `reason` after
/// its name.
pub(crate) fn unavailable_line(reason: &str) -> String {
    tr("Only my voice: {reason}.").replace("{reason}", reason)
}

/// Choose VoxLock over `widget` with `standing` known: `use_it` writes it
/// when a voice is recorded; otherwise the person hears why not.
pub(crate) fn choose(
    widget: &impl IsA<gtk::Widget>,
    standing: &Result<VoicePrint, String>,
    use_it: impl FnOnce(),
) {
    let reason = match (unavailable(standing), standing) {
        (Some(reason), _) => reason,
        (None, Ok(VoicePrint { voice: true, .. })) => return use_it(),
        (None, _) => tr("No voice is recorded yet: choose Only my voice on Speak to record it"),
    };
    crate::show_error(
        widget,
        &tr("Could not use Only my voice"),
        &unavailable_line(&reason),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each standing `voice-print show` prints against whether Só a minha
    /// voz can be chosen. Oracle: the command line's own refusal order,
    /// the package, then the CPU, then the measurement's error.
    #[test]
    fn unavailable_names_the_lack() {
        let standing = |installed, realtime, error: Option<&str>| {
            Ok(VoicePrint {
                installed,
                realtime,
                voice: false,
                error: error.map(str::to_owned),
            })
        };
        assert_eq!(
            unavailable(&standing(false, None, None)).as_deref(),
            Some("Not installed")
        );
        assert_eq!(
            unavailable(&standing(true, Some(false), None)).as_deref(),
            Some("This computer cannot use this without delaying the sound")
        );
        assert_eq!(
            unavailable(&standing(true, Some(false), Some("no audio"))).as_deref(),
            Some("Could not measure this computer: no audio")
        );
        assert_eq!(unavailable(&standing(true, Some(true), None)), None);
        assert_eq!(
            unavailable(&Err("broken".to_owned())).as_deref(),
            Some("Could not check this computer: broken")
        );
    }
}
