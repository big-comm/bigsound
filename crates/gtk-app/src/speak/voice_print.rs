//! Only my voice, VoxLock, which keeps only the voice the person recorded
//! and removes other voices: whether this computer can use it, and turning
//! it on on Speak or in a microphone's ⌄ on Microphones, which records the
//! voice first when none is.
mod recording;

use crate::tr;
use big_gtk_kit::alert::Alert;
use bigsound_audio::GlobalId;
use bigsound_core::microphone_chains::{self, VoicePrint};
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
pub(crate) use recording::level;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Whether Only my voice can be turned on here, or why that could not be
/// asked.
pub(crate) type Standing = Result<VoicePrint, String>;

/// What choosing Only my voice needs of the page that offers it.
#[derive(Clone)]
pub(crate) struct Choice {
    /// The microphone a voice is recorded from: its node and `node.name`.
    pub(crate) microphone: (GlobalId, String),
    /// Turns Only my voice on.
    pub(crate) use_it: Rc<dyn Fn()>,
    /// Gets each answer to whether Only my voice can be turned on here.
    pub(crate) told: Rc<dyn Fn(&Standing)>,
}

/// What the window says of the microphone app's failure `error` to answer
/// a check, without its arguments or paths, and without a final period:
/// [`unavailable_line`] ends the sentence.
fn said(error: bigsound_core::Error) -> String {
    let cause = match error {
        bigsound_core::Error::Failed(said)
            if said.starts_with(bigsound_core::tool::MICROPHONE_CLI) =>
        {
            eprintln!("bigsound-app: {said}");
            crate::damaged_file(&said).unwrap_or_else(|| tr("the microphone app did not answer"))
        }
        error => crate::cause(&crate::client::Failure::State(error)),
    };
    cause.trim_end_matches('.').to_owned()
}

/// Whether Only my voice can be turned on here, asked off the main loop: the first
/// time after the plugin changes takes seconds.
pub(crate) async fn standing() -> Standing {
    match gio::spawn_blocking(microphone_chains::voice_print).await {
        Ok(read) => read.map_err(said),
        Err(_) => Err(tr("The check stopped unexpectedly")),
    }
}

/// The last answer a page that offers Only my voice had to whether this
/// computer can use it; `None` until one comes.
#[derive(Default)]
pub(crate) struct Asked {
    pub(crate) standing: RefCell<Option<Standing>>,
    asking: Cell<bool>,
}

impl Asked {
    /// Ask again, unless that is being asked already; `told` runs once the
    /// answer is kept.
    pub(crate) fn ask(self: &Rc<Self>, told: impl FnOnce() + 'static) {
        if self.asking.replace(true) {
            return;
        }
        let asked = Rc::clone(self);
        glib::spawn_future_local(async move {
            let answer = standing().await;
            asked.asking.set(false);
            asked.standing.replace(Some(answer));
            told();
        });
    }
}

/// Why Only my voice cannot be chosen, after "Only my voice:"; `None`
/// once this computer can use it, recorded voice or not.
pub(crate) fn unavailable(standing: &Standing) -> Option<String> {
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

/// The line that says why Only my voice cannot be chosen: `reason` after
/// its name.
pub(crate) fn unavailable_line(reason: &str) -> String {
    tr("Only my voice: {reason}.").replace("{reason}", reason)
}

/// Whether Only my voice's switch can be used: `on`, to turn it off, or
/// once `standing` says this computer can use it.
pub(crate) fn offered(standing: Option<&Standing>, on: bool) -> bool {
    on || standing.is_some_and(|standing| unavailable(standing).is_none())
}

/// Name `button` `name` for a screen reader, longer than its label: GTK
/// names a button after its label by a relation that outranks its own name.
pub(crate) fn named(button: &gtk::Button, name: &str) {
    button.reset_relation(gtk::AccessibleRelation::LabelledBy);
    big_gtk_kit::tooltip::name_control(button, name);
}

/// Turn Only my voice on over `widget`, asking first whether it can be used: it
/// is written when a voice is recorded, "Record your voice" opens when none
/// is, otherwise the person hears why not.
pub(crate) fn choose(widget: &impl IsA<gtk::Widget>, choice: Choice) {
    let widget = widget.clone().upcast::<gtk::Widget>();
    glib::spawn_future_local(async move {
        let standing = standing().await;
        (choice.told)(&standing);
        match (unavailable(&standing), &standing) {
            (Some(reason), _) => crate::show_error(
                &widget,
                &tr("Could not use Only my voice"),
                &unavailable_line(&reason),
            ),
            (None, Ok(VoicePrint { voice: true, .. })) => (choice.use_it)(),
            (None, _) => {
                // Chosen before a voice was recorded: saving one switches it
                // on, as the saved page says, whether or not Use follows.
                let (told, use_it) = (choice.told.clone(), choice.use_it.clone());
                let told: Rc<dyn Fn(&Standing)> = Rc::new(move |standing: &Standing| {
                    told(standing);
                    if unavailable(standing).is_none()
                        && matches!(standing, Ok(VoicePrint { voice: true, .. }))
                    {
                        use_it();
                    }
                });
                record(&widget, Choice { told, ..choice });
            }
        }
    });
}

/// Open "Record your voice" over `widget` for `choice`; once a voice is
/// saved, whether Only my voice can be turned on is asked again.
pub(crate) fn record(widget: &impl IsA<gtk::Widget>, choice: Choice) {
    let told = choice.told.clone();
    let saved = Rc::new(move || {
        let told = told.clone();
        glib::spawn_future_local(async move { told(&standing().await) });
    });
    recording::open(widget, choice.microphone, saved, choice.use_it);
}

/// Ask over `opener` before forgetting the voice, then forget it: every
/// chain turns Only my voice off. A failure says why; `done` runs
/// after either. Cancel gives the focus back to `opener`.
pub(crate) fn delete(opener: &impl IsA<gtk::Widget>, done: impl Fn() + 'static) {
    let alert = Alert::new(
        Some(opener),
        Some(&tr("Delete your voice?")),
        Some(&tr(
            "Only my voice turns off. To use it again, record your voice once more.",
        )),
    );
    alert.add_response("cancel", &tr("Cancel"));
    alert.add_response("delete", &gettextrs::pgettext("voice print", "Delete"));
    alert.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    let opener = opener.clone().upcast::<gtk::Widget>();
    alert.choose(move |response| {
        if response != "delete" {
            opener.grab_focus();
            return;
        }
        glib::spawn_future_local(async move {
            let forgotten = match gio::spawn_blocking(microphone_chains::forget_voice).await {
                Ok(forgotten) => forgotten.map_err(said),
                Err(_) => Err(tr("The deletion stopped unexpectedly")),
            };
            if let Err(cause) = forgotten {
                crate::show_error(&opener, &tr("Could not delete your voice"), &cause);
            }
            done();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failure of `voice-print show` or `delete` reaches the window
    /// without the command's arguments. Oracle: core's `run`, which words
    /// a failure "<program> <arguments>: <cause>".
    #[test]
    fn failure_said_without_argv() {
        let failed = bigsound_core::Error::Failed(
            "biglinux-microphone-cli voice-print show: exited with status 1: error: busy".into(),
        );
        let cause = said(failed);
        assert!(!cause.contains("voice-print"), "{cause}");
        assert!(!cause.contains("biglinux-microphone-cli"), "{cause}");
        // A check changes nothing, so no change was refused.
        assert!(!cause.contains("refused"), "{cause}");
        let line = unavailable_line(&unavailable(&Err(cause)).unwrap());
        assert!(line.ends_with("answer.") && !line.ends_with(".."), "{line}");
    }

    /// Each standing `voice-print show` prints against whether Only my
    /// voice can be chosen. Oracle: the command line's own refusal order,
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
