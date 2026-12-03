// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the sound can come out: every socket a card offers, and what reaching
//! one would cost.

use super::{GlobalId, Graph, Node, NodeKind, PortDirection};
use crate::route::Route;
/// One place the sound can come out of.
///
/// **A socket, not a sink.** A card publishes a node per profile-device, and a
/// profile-device can have several sockets behind it: the internal card here has
/// one sink and two jacks. Anything that draws a row per sink therefore draws
/// one row where a person can see two holes in the back of their machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// The card this socket belongs to.
    pub card: GlobalId,
    /// The route's own index, which is what a write has to name.
    pub route: i32,
    /// What to call it: "Headphones", "HDMI / DisplayPort 2".
    pub description: String,
    /// The card's own ranking, kept so the caller can explain an order it did
    /// not choose.
    pub priority: i32,
    /// The sink carrying it **right now**. `None` for a socket that is merely
    /// reachable, which is the case this type exists for.
    pub node: Option<GlobalId>,
    /// What has to happen to the card first, when reaching this socket means
    /// changing its whole job. `None` when it is one write away.
    pub needs: Option<ProfileSwitch>,
}

/// The profile a socket needs, and the price of selecting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSwitch {
    /// The card's number for it.
    pub index: i32,
    /// What to call it: "Digital Stereo (HDMI 2) Output".
    pub description: String,
    /// The sockets that stop working if this is selected.
    ///
    /// A card that can do HDMI or analogue but not both
    /// is a choice with a consequence, and the person has to read the consequence
    /// before the sound leaves their speakers rather than after. Empty means
    /// nothing is lost and there is nothing to explain.
    pub loses: Vec<String>,
}

impl Graph {
    /// **Every place the sound can come out of, whether or not it has a node.**
    ///
    /// This is the answer a list of sinks cannot give.
    /// Three cases:
    ///
    /// - a socket the card is using: the line out, which has a sink and a level;
    /// - a socket of the *selected* profile that the card is not using: the
    ///   headphone jack, reachable with one `Route` write and no consequence;
    /// - a socket of *another* profile: the three HDMI outputs of a graphics
    ///   card sitting on `off`, reachable only by changing the card's whole job,
    ///   which has to be explained before it happens.
    ///
    /// Sockets with nothing plugged into them are left out: a row reading
    /// "Available" over an empty jack invents hardware, and `available` is the
    /// card's own answer rather than our guess. Ordered by the card's own
    /// priority so the headphones come above the line in wherever the driver
    /// ranks them that way, then by description so two identical cards do not
    /// swap places between readings.
    #[must_use]
    pub fn outputs(&self) -> Vec<Output> {
        let mut found: Vec<Output> = Vec::new();
        for ((card, _), socket) in &self.offered {
            if socket.direction != PortDirection::Output || !socket.available.worth_offering() {
                continue;
            }
            if !self.devices.contains_key(card) {
                continue;
            }
            let active = self.active_profile(*card);
            // In the selected profile: either being used right now, or one write
            // away. `profiles` empty means the card did not say, and the only
            // profile it can belong to is the one that is on.
            let in_profile = socket.profiles.is_empty()
                || active.is_some_and(|active| socket.profiles.contains(&active));
            let needs = if in_profile {
                None
            } else {
                match self.cheapest_profile(*card, socket) {
                    Some(switch) => Some(switch),
                    // No available profile reaches it. Offering it would be a row
                    // that cannot do what it says.
                    None => continue,
                }
            };
            found.push(Output {
                card: *card,
                route: socket.index,
                description: socket.description.clone(),
                priority: socket.priority,
                // The node only exists while the card is using this very socket,
                // which is the route it reports as active, not merely any route
                // sharing the profile-device.
                node: in_profile
                    .then(|| self.node_on(*card, socket))
                    .flatten()
                    .map(|node| node.id),
                needs,
            });
        }
        found.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.description.cmp(&right.description))
                .then_with(|| left.card.cmp(&right.card))
                .then_with(|| left.route.cmp(&right.route))
        });
        found
    }

    /// The sink carrying this socket, if the card is on this socket right now.
    fn node_on(&self, card: GlobalId, socket: &Route) -> Option<&Node> {
        let device = self.active_profile(card).map_or(socket.device, |profile| {
            self.socket_device(card, socket, profile)
        });
        let active = self.routes.get(&(card, device))?;
        if active.index != socket.index {
            return None;
        }
        self.nodes.values().find(|node| {
            node.device_id == Some(card)
                && node.card_profile_device == Some(device)
                && node.kind == NodeKind::Sink
        })
    }

    /// The least disruptive profile that reaches this socket, and what selecting
    /// it would take away.
    ///
    /// Least disruptive means "loses the fewest sockets somebody might be using".
    /// A card can reach one HDMI output through three different profiles and they
    /// are not equivalent: one of them also keeps the analogue output alive.
    ///
    /// **Inputs count, and they count most.** Reaching the headphone socket of a
    /// USB microphone can mean selecting an output-only profile, which takes the
    /// microphone itself away. Counting only outputs would report "nothing is
    /// lost" for a change that silences the person in their own meeting.
    fn cheapest_profile(&self, card: GlobalId, socket: &Route) -> Option<ProfileSwitch> {
        let active = self.active_profile(card);
        // A socket that lists no profiles is one of the active profile alone.
        let kept_in = |other: &Route, index: i32| {
            if other.profiles.is_empty() {
                active == Some(index)
            } else {
                other.profiles.contains(&index)
            }
        };
        let in_use: Vec<&Route> = active
            .map(|active| {
                self.offered
                    .iter()
                    .filter(|((device, _), other)| {
                        *device == card
                            && other.available.worth_offering()
                            && kept_in(other, active)
                    })
                    .map(|(_, other)| other)
                    .collect()
            })
            .unwrap_or_default();
        socket
            .profiles
            .iter()
            .filter_map(|index| {
                let profile = self
                    .profiles
                    .get(&(card, *index))
                    .filter(|known| known.available.worth_offering())?;
                let lost: Vec<&&Route> = in_use
                    .iter()
                    .filter(|other| !kept_in(other, *index))
                    .collect();
                let inputs = lost
                    .iter()
                    .filter(|other| other.direction == PortDirection::Input)
                    .count();
                let switch = ProfileSwitch {
                    index: profile.index,
                    description: profile.description.clone(),
                    loses: lost.iter().map(|other| other.description.clone()).collect(),
                };
                Some((inputs, switch))
            })
            // Inputs lost count first: a microphone gone silences a call.
            .min_by(|(left_inputs, left), (right_inputs, right)| {
                left_inputs
                    .cmp(right_inputs)
                    .then_with(|| left.loses.len().cmp(&right.loses.len()))
                    .then_with(|| left.index.cmp(&right.index))
            })
            .map(|(_, switch)| switch)
    }
}
