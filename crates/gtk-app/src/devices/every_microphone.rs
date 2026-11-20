//! Entrada's "Filtros de todos os microfones": the microphone app's
//! filters, which every microphone without filters of its own follows, and
//! how many microphones follow them now.
use super::chain::Chain;
use crate::client::Client;
use crate::tr;
use bigsound_core::state::State;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::{Rc, Weak};

pub(super) struct EveryMicrophone {
    pub(super) group: adw::PreferencesGroup,
    chain: Rc<Chain>,
}

impl EveryMicrophone {
    pub(super) fn new(client: &Weak<Client>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Filters of every microphone"))
            .build();
        let chain = Chain::of_every(client, &[]);
        for row in &chain.rows {
            group.add(row);
        }
        chain.connect();
        EveryMicrophone { group, chain }
    }

    /// Show the app's filters and who follows them, as `state` tells.
    pub(super) fn show(&self, state: &State) {
        self.group.set_description(Some(&description(state)));
        self.chain
            .show_view(state.shared.as_ref().map(|shared| &shared.chain));
    }
}

/// How many of the microphones `processing.lua` tells of follow the app's
/// filters, and how many have their own.
fn followers(state: &State) -> (usize, usize) {
    let own = state
        .microphones
        .keys()
        .filter(|key| state.chains.get(*key).is_some_and(|view| view.own))
        .count();
    (state.microphones.len() - own, own)
}

/// Who follows the app's filters, or why they are not known.
fn description(state: &State) -> String {
    if let Some(error) = state.shared_error.as_ref().or(state.chains_error.as_ref()) {
        return tr("Could not read the settings: {error}").replace("{error}", error);
    }
    if state.shared.is_none() {
        return tr("Reading the settings");
    }
    let (following, own) = followers(state);
    if following + own == 0 {
        return tr("Microphones without filters of their own follow these");
    }
    let mut sentences = vec![if following == 0 {
        tr("No microphone follows these filters now.")
    } else {
        gettextrs::ngettext(
            "{count} microphone follows these filters now.",
            "{count} microphones follow these filters now.",
            u32::try_from(following).unwrap_or(u32::MAX),
        )
        .replace("{count}", &following.to_string())
    }];
    if own > 0 {
        sentences.push(
            gettextrs::ngettext(
                "{count} microphone has filters of its own.",
                "{count} microphones have filters of their own.",
                u32::try_from(own).unwrap_or(u32::MAX),
            )
            .replace("{count}", &own.to_string()),
        );
    }
    sentences.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigsound_core::metadata::Capturing;
    use bigsound_core::microphone_chains::{ChainView, SharedView};

    fn state(own: &[bool]) -> State {
        let mut state = State {
            shared: Some(SharedView::default()),
            ..State::default()
        };
        for (n, own) in own.iter().enumerate() {
            let key = format!("mic{n}");
            state.microphones.insert(key.clone(), Capturing::default());
            let view = ChainView {
                own: *own,
                ..ChainView::default()
            };
            state.chains.insert(key, view);
        }
        state
    }

    /// Oracle: the microphones counted by hand in each row.
    #[test]
    fn description_counts_followers() {
        let rows: [(&[bool], &str); 4] = [
            (&[], "Microphones without filters of their own follow these"),
            (&[false], "1 microphone follows these filters now."),
            (
                &[false, false, true],
                "2 microphones follow these filters now. 1 microphone has filters of its own.",
            ),
            (
                &[true, true],
                "No microphone follows these filters now. 2 microphones have filters of their own.",
            ),
        ];
        for (own, said) in rows {
            assert_eq!(description(&state(own)), said, "{own:?}");
        }
    }

    #[test]
    fn description_says_unknown_and_errors() {
        let mut reading = state(&[false]);
        reading.shared = None;
        assert_eq!(description(&reading), "Reading the settings");
        reading.chains_error = Some("broken".into());
        assert_eq!(description(&reading), "Could not read the settings: broken");
    }
}
