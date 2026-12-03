// SPDX-License-Identifier: GPL-3.0-or-later
//! A card's profiles: the one job it is doing, and the jobs it could do.

use pipewire::spa;
use spa::pod::{Object, Pod, Value, ValueArray};

use crate::pod::{as_availability, as_int, property, serialize};
use crate::route::Availability;

/// One whole job a card can be doing: analogue out plus a microphone in, or
/// HDMI, or nothing at all.
///
/// **A card does one at a time, and that is why HDMI is invisible.** The
/// graphics card here is on `off`, so it publishes no sink; reaching one of its
/// three HDMI sockets means selecting a profile first, and selecting one can
/// take another socket away, which has to be explained before it happens
/// rather than discovered afterwards.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// The card's own number, and the only thing a write has to send.
    pub index: i32,
    /// `output:hdmi-stereo-extra1`. For matching, never for showing.
    pub name: String,
    /// What to call it: "Digital Stereo (HDMI 2) Output".
    pub description: String,
    /// Whether the hardware for it is there.
    pub available: Availability,
    /// The card's own ranking of its jobs, higher first: the one a session
    /// manager would pick for a card nobody chose for.
    pub priority: i32,
    /// How many outputs this job gives the card, and how many inputs.
    ///
    /// **The consequence, in numbers.** Switching a card's job is
    /// asked for once and lived with afterwards, so the interface has to say what
    /// it costs before it happens, and for the case people actually meet, a
    /// Bluetooth headset, the whole answer is here: the high-fidelity jobs have
    /// one sink and no source, the headset job has one of each. A profile without a microphone
    /// is not a guess about Bluetooth, it is `sources` being zero.
    ///
    /// Read from the profile's `classes`, whose shape `pw-dump` shows; see
    /// `classes_of`.
    pub sinks: u32,
    /// See [`Profile::sinks`].
    pub sources: u32,
    /// The profile-device numbers this job opens, from the `card.profile.devices`
    /// of its classes: a socket is carried by the one of its own devices that
    /// is also here.
    pub devices: Vec<i32>,
}

/// Read one entry of `EnumProfile`, or the active `Profile`.
#[must_use]
pub(crate) fn profile_from_pod(pod: &Pod) -> Option<Profile> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    let mut profile = Profile::default();
    let mut index = None;
    for property in &object.properties {
        match property.key {
            spa::sys::SPA_PARAM_PROFILE_index => index = as_int(&property.value),
            spa::sys::SPA_PARAM_PROFILE_available => {
                profile.available = as_availability(&property.value);
            }
            spa::sys::SPA_PARAM_PROFILE_priority => {
                profile.priority = as_int(&property.value).unwrap_or(0);
            }
            spa::sys::SPA_PARAM_PROFILE_name => {
                if let Value::String(text) = &property.value {
                    profile.name = text.clone();
                }
            }
            spa::sys::SPA_PARAM_PROFILE_description => {
                if let Value::String(text) = &property.value {
                    profile.description = text.clone();
                }
            }
            spa::sys::SPA_PARAM_PROFILE_classes => {
                (profile.sinks, profile.sources, profile.devices) = classes_of(&property.value);
            }
            _ => {}
        }
    }
    profile.index = index?;
    Some(profile)
}

/// How many outputs and inputs a profile's `classes` promise, and the
/// profile-devices they are.
///
/// **The shape, as `pw-dump` reports it for an internal card** (profile
/// `output:analog-stereo+input:analog-stereo`):
///
/// ```text
/// classes = [ 2,
///             [ "Audio/Source", 1, "card.profile.devices", [ 3 ] ],
///             [ "Audio/Sink",   1, "card.profile.devices", [ 4 ] ] ]
/// ```
///
/// A struct whose first field is how many class entries follow, then one struct
/// per class: its name, how many of them, and which devices of the profile they
/// are. The leading count is not a struct, so walking only the structs skips it
/// without having to trust it, and a count that disagreed with the entries would
/// otherwise be a number this desktop repeated wrongly.
///
/// `off` carries `classes = [ 0 ]` and answers `(0, 0)`, which is the right
/// reading: a card in `off` publishes nothing.
fn classes_of(value: &Value) -> (u32, u32, Vec<i32>) {
    let Value::Struct(entries) = value else {
        return (0, 0, Vec::new());
    };
    let (mut sinks, mut sources, mut devices) = (0, 0, Vec::new());
    for entry in entries {
        let Value::Struct(fields) = entry else {
            continue;
        };
        let mut fields = fields.iter();
        let Some(Value::String(class)) = fields.next() else {
            continue;
        };
        let count = match fields.next() {
            Some(Value::Int(many)) => u32::try_from(*many).unwrap_or(0),
            _ => 0,
        };
        match class.as_str() {
            "Audio/Sink" => sinks += count,
            "Audio/Source" => sources += count,
            _ => {}
        }
        if let (Some(Value::String(key)), Some(Value::ValueArray(ValueArray::Int(listed)))) =
            (fields.next(), fields.next())
            && key == "card.profile.devices"
        {
            devices.extend_from_slice(listed);
        }
    }
    (sinks, sources, devices)
}

/// The bytes that put a card on one of its profiles, saved as WirePlumber
/// saves a person's choice.
///
/// # Errors
/// Only if the profile cannot be serialized, which would be a bug here rather
/// than anything the server did.
pub fn profile_pod(index: i32) -> Result<Vec<u8>, String> {
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamProfile,
        id: spa::sys::SPA_PARAM_Profile,
        properties: vec![
            property(spa::sys::SPA_PARAM_PROFILE_index, Value::Int(index)),
            property(spa::sys::SPA_PARAM_PROFILE_save, Value::Bool(true)),
        ],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xorshift::Xorshift;

    /// **A profile says how many outputs and inputs it gives the card**, and this
    /// is the pod shape it says it in, built here exactly as this machine's
    /// internal card sends it, `pw-dump`'s
    /// `classes = [ 2, [ "Audio/Source", 1, … ], [ "Audio/Sink", 1, … ] ]`.
    ///
    /// The numbers are the consequence of a job: a profile without a microphone is `sources == 0`, and
    /// a reader that skipped `classes` could only guess at it.
    #[test]
    fn profile_counts_outputs_and_inputs() {
        let classes = Value::Struct(vec![
            Value::Int(2),
            Value::Struct(vec![
                Value::String(String::from("Audio/Source")),
                Value::Int(1),
                Value::String(String::from("card.profile.devices")),
                Value::ValueArray(ValueArray::Int(vec![3])),
            ]),
            Value::Struct(vec![
                Value::String(String::from("Audio/Sink")),
                Value::Int(1),
                Value::String(String::from("card.profile.devices")),
                Value::ValueArray(ValueArray::Int(vec![4])),
            ]),
        ]);
        let bytes = serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::sys::SPA_PARAM_EnumProfile,
            properties: vec![
                property(spa::sys::SPA_PARAM_PROFILE_index, Value::Int(1)),
                property(
                    spa::sys::SPA_PARAM_PROFILE_name,
                    Value::String(String::from("output:analog-stereo+input:analog-stereo")),
                ),
                property(spa::sys::SPA_PARAM_PROFILE_priority, Value::Int(6565)),
                property(spa::sys::SPA_PARAM_PROFILE_classes, classes),
            ],
        }))
        .expect("a profile serializes");
        let read =
            profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses");
        assert_eq!((read.sinks, read.sources), (1, 1));
        assert_eq!(read.devices, [3, 4]);
        assert_eq!(read.priority, 6565);

        // `off` sends the count and no entries, and answers `(0, 0)`.
        let bytes = serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::sys::SPA_PARAM_EnumProfile,
            properties: vec![
                property(spa::sys::SPA_PARAM_PROFILE_index, Value::Int(0)),
                property(
                    spa::sys::SPA_PARAM_PROFILE_classes,
                    Value::Struct(vec![Value::Int(0)]),
                ),
            ],
        }))
        .expect("a profile serializes");
        let read =
            profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses");
        assert_eq!((read.sinks, read.sources), (0, 0));
    }

    /// A profile write carries its number and nothing else; reading it back is
    /// how the pair stays in step.
    #[test]
    fn profile_write_round_trips() {
        let bytes = profile_pod(7).expect("a profile serializes");
        let read = profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!(read.index, 7);
    }

    /// Oracle: a pod stores an int as its four bytes, so every index, the
    /// extremes included, reads back as itself.
    #[test]
    fn any_profile_index_reads_back() {
        let mut random = Xorshift(0x5eed_0005);
        let drawn = (0..1000).map(|_| i32::from_ne_bytes(random.next_u32().to_ne_bytes()));
        for index in [i32::MIN, -1, 0, i32::MAX].into_iter().chain(drawn) {
            let bytes = profile_pod(index).expect("a profile serializes");
            let read =
                profile_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
            assert_eq!(read.index, index);
        }
    }
}
