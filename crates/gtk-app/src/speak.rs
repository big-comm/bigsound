//! Speak, the page of the microphone in use: its card (the microphone with
//! the device menu, its level and "Details", its volume with mute, "Adjust volume
//! for my voice" and "Hear my voice"), the card that cleans the
//! voice (the noise filter, Light or High quality, its intensity, Only my
//! voice and echo removal), the card of Voice sound, and the way to More
//! options, which leads on to Microphones.
//!
//! The controls change the chain the microphone in use plays: its own when
//! it has one, else every microphone's (see [`MicrophoneChain`]). Echo
//! removal, the voice gate and the filters' master switch are every
//! microphone's.
mod card;
mod cleaning;
mod more;
pub(crate) mod voice_print;
mod voice_sound;

use crate::audio::Audio;
use crate::client::{Client, Command, drag_chain, send};
use crate::naming::naming;
use crate::processing::{way_list, way_row};
use crate::report::Fix;
use crate::tr;
use bigsound_audio::{GlobalId, Graph, SPECTRUM_BANDS};
use bigsound_core::metadata::{Capturing, Hosted};
use bigsound_core::microphone_chains::{
    ChainView, DENOISER, ONLY_MY_VOICE, Owner, SWITCH, SharedView,
};
use bigsound_core::state::State;
use card::MicrophoneCard;
use cleaning::Cleaning;
use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use more::More;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use voice_sound::VoiceSound;

/// The chain a microphone plays, its own or every microphone's, as the
/// microphone app shows it, and whether the app's filters are on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MicrophoneChain {
    owner: Owner,
    view: ChainView,
    filters_on: bool,
}

impl MicrophoneChain {
    /// The chain the microphone `name` plays; `None` while the app's
    /// settings are unread.
    pub(crate) fn of(state: &State, name: &str) -> Option<Self> {
        let shared = state.shared.as_ref()?;
        let own = Capturing::of(&state.microphones, name).and_then(|(key, _)| {
            let view = state.chains.get(key).filter(|view| view.own)?;
            Some((Owner::Microphone(key.clone()), view.clone()))
        });
        let (owner, view) = own.unwrap_or_else(|| (Owner::Every, shared.chain.clone()));
        Some(MicrophoneChain {
            owner,
            view,
            filters_on: shared.mic,
        })
    }

    /// Whether its noise filter runs.
    pub(crate) fn noise_on(&self) -> bool {
        self.filters_on && self.view.denoiser
    }

    /// Turn its noise filter on or off, the app's filters on with it when
    /// they are off.
    pub(crate) fn write_noise(
        &self,
        client: &Weak<Client>,
        widget: &impl IsA<gtk::Widget>,
        on: bool,
    ) {
        self.write_switch(client, widget, DENOISER, on);
    }

    /// Turn Only my voice on or off, as [`Self::write_noise`].
    pub(crate) fn write_voice(
        &self,
        client: &Weak<Client>,
        widget: &impl IsA<gtk::Widget>,
        on: bool,
    ) {
        self.write_switch(client, widget, ONLY_MY_VOICE, on);
    }

    /// Turn the chain's switch `word` on or off, the app's filters on with
    /// it when they are off.
    fn write_switch(
        &self,
        client: &Weak<Client>,
        widget: &impl IsA<gtk::Widget>,
        word: &'static str,
        on: bool,
    ) {
        if on && !self.filters_on {
            let every = Command::Chain(Owner::Every, vec![(SWITCH, switch_word(true))]);
            send(client, widget, every);
        }
        let sets = vec![(word, switch_word(on))];
        send(client, widget, Command::Chain(self.owner.clone(), sets));
    }

    /// Whether Only my voice plays.
    pub(crate) fn only_my_voice(&self) -> bool {
        self.filters_on && self.view.only_my_voice
    }
}

/// The microphone app's word for a switch.
fn switch_word(on: bool) -> String {
    if on { "on" } else { "off" }.to_owned()
}

/// Echo removal's mode off, as its choices and its line say it.
fn echo_off() -> String {
    gettextrs::pgettext("echo cancellation", "Off")
}

/// What echo removal does now, as `processing.lua` tells in `told`, for
/// the settings `shared`.
fn canceler_note(shared: &SharedView, told: Option<&Hosted>) -> String {
    if !shared.mic {
        return tr("Off while the microphone filters are off");
    }
    let Some(told) = told else {
        return tr("Checking");
    };
    match (told.loaded, told.reason.as_str()) {
        (true, _) => tr("People on the call do not hear their own voice back"),
        (false, "headphones") => tr("Off with headphones"),
        (false, "no-microphone") => tr("Not running: no microphone in use"),
        (false, "fault") => tr("Stopped working: use Try again above"),
        (false, "failed") => tr("Could not start"),
        (false, _) => tr("Not running"),
    }
}

/// Where Speak's controls write: the chain of the microphone in use, and
/// every microphone's settings.
struct Writer {
    chain: RefCell<Option<MicrophoneChain>>,
    /// Set while the page shows values, which it then does not write.
    updating: Cell<bool>,
    client: Weak<Client>,
}

impl Writer {
    /// The owner of the chain the controls change; `None` while unread or
    /// while the page shows values.
    fn owner(&self) -> Option<Owner> {
        if self.updating.get() {
            return None;
        }
        self.chain
            .borrow()
            .as_ref()
            .map(|chain| chain.owner.clone())
    }

    /// Make `sets` on the chain of the microphone in use.
    fn chain(&self, widget: &impl IsA<gtk::Widget>, sets: Vec<(&'static str, String)>) {
        if let Some(owner) = self.owner() {
            send(&self.client, widget, Command::Chain(owner, sets));
        }
    }

    /// A slider of the chain of the microphone in use moved to `value`.
    fn drag(&self, word: &'static str, value: String) {
        if let Some(owner) = self.owner() {
            drag_chain(&self.client, &owner, word, value);
        }
    }

    /// Make `sets` on every microphone's settings.
    fn every(&self, widget: &impl IsA<gtk::Widget>, sets: Vec<(&'static str, String)>) {
        if !self.updating.get() {
            send(&self.client, widget, Command::Chain(Owner::Every, sets));
        }
    }

    /// A slider of every microphone's settings moved to `value`.
    fn drag_every(&self, word: &'static str, value: String) {
        if !self.updating.get() {
            drag_chain(&self.client, &Owner::Every, word, value);
        }
    }
}

/// The microphone in use, as Speak names it: its node, `node.name` and
/// name.
type InUse = Option<(GlobalId, String, String)>;

pub struct Speak {
    pub page: gtk::ScrolledWindow,
    /// A failed plugin that keeps the filters out of the microphone in use,
    /// with Try again, as Listen's banner says it.
    banner: adw::Banner,
    pub more_page: adw::PreferencesPage,
    card: Rc<MicrophoneCard>,
    cleaning: Rc<Cleaning>,
    voice: Rc<VoiceSound>,
    more: Rc<More>,
    writer: Rc<Writer>,
    /// The chain and every microphone's settings shown last: the sliders
    /// move only when they change, so a reading during a drag, before the
    /// files have the new value, leaves them where they are.
    shown: RefCell<Option<(Option<MicrophoneChain>, Option<SharedView>)>>,
    /// The microphone in use the controls show.
    shown_in_use: RefCell<InUse>,
    state: RefCell<State>,
    audio: Weak<Audio>,
}

impl Speak {
    pub fn new(audio: &Rc<Audio>, client: &Weak<Client>) -> Rc<Self> {
        let weak_audio = Rc::downgrade(audio);
        let writer = Rc::new(Writer {
            chain: RefCell::default(),
            updating: Cell::new(false),
            client: client.clone(),
        });
        let card = MicrophoneCard::new(&weak_audio, client);
        let cleaning = Cleaning::new(&writer);
        let voice = VoiceSound::new(&writer);
        let more = More::new(&writer);
        let more_row = way_row(
            "speak-more",
            None,
            &tr("More options"),
            &tr(
                "When to remove the echo, silence when I'm not speaking, even out loud and quiet speech, and each microphone",
            ),
        );
        let banner = crate::processing::fault_banner();
        banner.set_button_label(Some(&Fix::TryAgain.label()));
        let page = crate::home::scrolled_column(
            crate::home::PAGE_TOP,
            &[
                banner.upcast_ref(),
                card.root.upcast_ref(),
                cleaning.root.upcast_ref(),
                voice.root.upcast_ref(),
                way_list(&[&more_row]).upcast_ref(),
            ],
        );
        let try_again = client.clone();
        banner.connect_button_clicked(move |banner| send(&try_again, banner, Command::ResetFaults));
        let speak = Rc::new(Speak {
            page,
            banner,
            more_page: more.page.clone(),
            card,
            cleaning,
            voice,
            more,
            writer,
            shown: RefCell::default(),
            shown_in_use: RefCell::default(),
            state: RefCell::default(),
            audio: weak_audio,
        });
        speak.show(audio.graph().as_ref());
        let cleaning = Rc::downgrade(&speak.cleaning);
        speak.page.connect_map(move |_| {
            if let Some(cleaning) = cleaning.upgrade() {
                cleaning.check();
            }
        });
        speak
    }

    /// BigSound's state changed.
    pub fn sync(&self, state: &State) {
        self.state.replace(state.clone());
        self.card.sync(state);
        if let Some(audio) = self.audio.upgrade() {
            self.show_chain(audio.graph().as_ref(), true);
        }
    }

    /// A reading of the graph, or that PipeWire is away.
    pub fn show(&self, graph: Option<&Graph>) {
        self.card.show(graph);
        self.show_chain(graph, false);
    }

    /// The controls of the chain the microphone in use plays, left alone
    /// unless that microphone, its settings or `again` (a new state) say
    /// otherwise: the last state would undo a change still being written.
    fn show_chain(&self, graph: Option<&Graph>, again: bool) {
        let in_use: InUse = graph.and_then(|graph| {
            let node = graph.default_source()?;
            Some((node.id, node.name.clone(), naming(graph, node).name))
        });
        let state = self.state.borrow();
        let chain = in_use
            .as_ref()
            .and_then(|(_, name, _)| MicrophoneChain::of(&state, name));
        self.writer.chain.replace(chain.clone());
        self.cleaning
            .microphone
            .replace(in_use.as_ref().map(|(node, name, _)| (*node, name.clone())));
        let told = in_use
            .as_ref()
            .and_then(|(_, name, _)| Capturing::of(&state.microphones, name))
            .map(|(_, told)| told);
        let canceler = state.canceler.as_ref();
        self.show_fault(
            told.and_then(|told| told.fault.as_deref())
                .or_else(|| canceler?.fault.as_deref()),
        );
        let fallback = told.and_then(|told| told.fallback.as_deref());
        let device = in_use.as_ref().map(|(_, _, device)| device.clone());
        let read = Some((chain.clone(), state.shared.clone()));
        let fresh = *self.shown.borrow() != read;
        let moved = *self.shown_in_use.borrow() != in_use;
        if !(again || fresh || moved) {
            return;
        }
        self.shown.replace(read);
        self.shown_in_use.replace(in_use);
        self.writer.updating.set(true);
        self.cleaning.show(
            &state,
            (chain.as_ref(), fresh),
            (device.as_deref(), fallback),
        );
        self.voice.show(chain.as_ref(), fresh);
        self.more
            .show(&state, (chain.as_ref(), fresh), device.as_deref());
        self.writer.updating.set(false);
    }

    /// The banner while the plugin `fault` keeps the filters out of the
    /// microphone in use, or the echo canceler out; it takes no room
    /// otherwise.
    fn show_fault(&self, fault: Option<&str>) {
        let said = fault.map(crate::running::microphone_fault);
        self.banner.set_visible(said.is_some());
        self.banner.set_revealed(said.is_some());
        if let Some(said) = said {
            // A banner's title is markup.
            self.banner.set_title(&glib::markup_escape_text(&said));
        }
    }

    /// The microphone worth metering while Speak shows: the one in use while
    /// a program records it, not muted.
    pub fn metered(&self, graph: &Graph) -> Option<GlobalId> {
        self.card.metered(graph)
    }

    /// The meter and the analyzer rest unless `node` is metered.
    pub fn meter(&self, node: Option<GlobalId>) {
        self.card.meter(node);
    }

    /// A reading of the sound arriving at `node`.
    pub fn level(&self, node: GlobalId, peak: f32) {
        self.card.level(node, peak);
        voice_print::level(node, peak);
    }

    /// A reading of the spectrum of `node`.
    pub fn spectrum(&self, node: GlobalId, bands: &[f32; SPECTRUM_BANDS]) {
        self.card.spectrum(node, bands);
    }

    /// "Details", whose analyzer needs the spectrum while it is open.
    pub fn details(&self) -> &gtk::ToggleButton {
        &self.card.details.button
    }

    /// Whether the analyzer shows.
    pub fn details_open(&self) -> bool {
        self.card.details.open()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_core::microphone_chains::SharedView;

    /// Oracle: the reasons `processing.lua` gives in `canceller`, each with
    /// the owner's words for it.
    #[test]
    fn canceler_note_says_the_outcome() {
        let on = SharedView {
            mic: true,
            ..SharedView::default()
        };
        let told = |loaded, reason: &str| Hosted {
            loaded,
            reason: reason.into(),
            fault: None,
        };
        let rows = [
            (
                true,
                "on",
                "People on the call do not hear their own voice back",
            ),
            (
                true,
                "speakers",
                "People on the call do not hear their own voice back",
            ),
            (false, "headphones", "Off with headphones"),
            (false, "off", "Not running"),
            (false, "no-microphone", "Not running: no microphone in use"),
            (false, "fault", "Stopped working: use Try again above"),
            (false, "failed", "Could not start"),
        ];
        for (loaded, reason, said) in rows {
            assert_eq!(
                canceler_note(&on, Some(&told(loaded, reason))),
                said,
                "{reason}"
            );
        }
        assert_eq!(canceler_note(&on, None), "Checking");
        assert_eq!(
            canceler_note(&SharedView::default(), Some(&told(true, "on"))),
            "Off while the microphone filters are off"
        );
    }

    /// A microphone with a chain of its own plays it; any other, and one
    /// `processing.lua` does not tell of, every microphone's.
    #[test]
    fn microphone_plays_own_or_every_chain() {
        let every = ChainView {
            denoiser: true,
            ..ChainView::default()
        };
        let own = ChainView {
            own: true,
            ..ChainView::default()
        };
        let mut state = State {
            shared: Some(SharedView {
                mic: true,
                chain: every.clone(),
                ..SharedView::default()
            }),
            ..State::default()
        };
        assert_eq!(MicrophoneChain::of(&State::default(), "mic"), None);
        state.microphones.insert("mic".into(), Capturing::default());
        state.chains.insert("mic".into(), own);
        let chain = MicrophoneChain::of(&state, "mic").expect("the settings are read");
        assert_eq!(chain.owner, Owner::Microphone("mic".into()));
        assert!(!chain.noise_on());
        let other = MicrophoneChain::of(&state, "other").expect("the settings are read");
        assert_eq!((other.owner, other.view), (Owner::Every, every));
        state.chains.insert("mic".into(), ChainView::default());
        assert_eq!(
            MicrophoneChain::of(&state, "mic").map(|chain| chain.owner),
            Some(Owner::Every)
        );
    }
}
