// SPDX-License-Identifier: GPL-3.0-or-later
//! The codec a Bluetooth card sends its sound in, within its profile.

use pipewire::spa;
use spa::pod::{Object, Pod, Value};

use crate::pod::{property, serialize};

/// One codec a Bluetooth card can use in its current profile.
///
/// BlueZ cards publish the list as the `PropInfo` of
/// `SPA_PROP_bluetoothAudioCodec` and the codec in use in their `Props`, which
/// is what pavucontrol's codec choice reads through `pipewire-pulse`. The list
/// holds the codecs of the profile's family only: A2DP codecs while playing in
/// high fidelity, the call codecs in the headset profile. Each A2DP codec is
/// also a profile of its own (`a2dp-sink-aac`), so [`crate::Graph::profiles_of`]
/// lists the same choices across families.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothCodec {
    /// SPA's number for it, `SPA_BLUETOOTH_AUDIO_CODEC_*`: what a write names.
    pub id: u32,
    /// The codec's own name, untranslated: "SBC", "AAC", "LDAC", "aptX HD".
    pub description: String,
}

/// The codecs a `PropInfo` param offers, or `None` when it describes another
/// property.
///
/// The labels carry `(id, name)` pairs for exactly the codecs in the type's
/// choice, so they are the whole list. Ids are `Int` there, not `Id`, as
/// `bluez5-device.c` notes.
#[must_use]
pub(crate) fn bluetooth_codecs_from_pod(pod: &Pod) -> Option<Vec<BluetoothCodec>> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    let mut ours = false;
    let mut codecs = Vec::new();
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa::sys::SPA_PROP_INFO_id, Value::Id(id)) => {
                ours = id.0 == spa::sys::SPA_PROP_bluetoothAudioCodec;
            }
            (spa::sys::SPA_PROP_INFO_labels, Value::Struct(labels)) => {
                for [id, description] in labels.as_chunks::<2>().0 {
                    if let (Value::Int(id), Value::String(description)) = (id, description)
                        && let Ok(id) = u32::try_from(*id)
                    {
                        codecs.push(BluetoothCodec {
                            id,
                            description: description.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    ours.then_some(codecs)
}

/// The codec a card's `Props` says it is using.
#[must_use]
pub(crate) fn bluetooth_codec_from_pod(pod: &Pod) -> Option<u32> {
    let (_, value) =
        spa::pod::deserialize::PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?;
    let Value::Object(object) = value else {
        return None;
    };
    object
        .properties
        .iter()
        .find_map(|property| match (property.key, &property.value) {
            (spa::sys::SPA_PROP_bluetoothAudioCodec, Value::Id(id)) => Some(id.0),
            _ => None,
        })
}

/// The bytes that switch a Bluetooth card to `codec` within its profile.
///
/// # Errors
/// As [`crate::route::props_pod`].
pub(crate) fn bluetooth_codec_pod(codec: u32) -> Result<Vec<u8>, String> {
    serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: spa::sys::SPA_PARAM_Props,
        properties: vec![property(
            spa::sys::SPA_PROP_bluetoothAudioCodec,
            Value::Id(spa::utils::Id(codec)),
        )],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xorshift::Xorshift;

    /// A headset in A2DP offering SBC, AAC and LDAC, built the way
    /// `build_prop_info_codec` in `bluez5-device.c` builds it: an enum choice
    /// of `Int` whose first entry repeats as the default, and labels pairing
    /// each id with its name.
    fn codec_info(property_id: u32) -> Vec<u8> {
        use spa::utils::{Choice, ChoiceEnum, ChoiceFlags};
        let ids = [
            spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_SBC,
            spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_AAC,
            spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_LDAC,
        ]
        .map(|id| i32::try_from(id).expect("small"));
        let mut labels = Vec::new();
        for (id, name) in ids.iter().zip(["SBC", "AAC", "LDAC"]) {
            labels.push(Value::Int(*id));
            labels.push(Value::String(String::from(name)));
        }
        serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_PropInfo,
            id: spa::sys::SPA_PARAM_PropInfo,
            properties: vec![
                property(
                    spa::sys::SPA_PROP_INFO_id,
                    Value::Id(spa::utils::Id(property_id)),
                ),
                property(
                    spa::sys::SPA_PROP_INFO_description,
                    Value::String(String::from("Air codec")),
                ),
                property(
                    spa::sys::SPA_PROP_INFO_type,
                    Value::Choice(spa::pod::ChoiceValue::Int(Choice(
                        ChoiceFlags::empty(),
                        ChoiceEnum::Enum {
                            default: ids[0],
                            alternatives: ids.to_vec(),
                        },
                    ))),
                ),
                property(spa::sys::SPA_PROP_INFO_labels, Value::Struct(labels)),
            ],
        }))
        .expect("serialises")
    }

    #[test]
    fn bluetooth_codecs_read_from_prop_info() {
        let bytes = codec_info(spa::sys::SPA_PROP_bluetoothAudioCodec);
        let codecs = bluetooth_codecs_from_pod(Pod::from_bytes(&bytes).expect("valid pod"))
            .expect("the codec property");
        let names: Vec<(u32, &str)> = codecs
            .iter()
            .map(|codec| (codec.id, codec.description.as_str()))
            .collect();
        assert_eq!(names, vec![(1, "SBC"), (4, "AAC"), (8, "LDAC")]);

        // The card's other PropInfo, the offload switch, is not a codec list.
        let bytes = codec_info(spa::sys::SPA_PROP_bluetoothOffloadActive);
        assert_eq!(
            bluetooth_codecs_from_pod(Pod::from_bytes(&bytes).expect("valid pod")),
            None
        );
    }

    /// The card's `Props` as `build_props` sends them, and the write that
    /// switches codec read back through the same reader.
    #[test]
    fn bluetooth_codec_round_trips() {
        let props = serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Props,
            id: spa::sys::SPA_PARAM_Props,
            properties: vec![
                property(
                    spa::sys::SPA_PROP_bluetoothAudioCodec,
                    Value::Id(spa::utils::Id(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_AAC)),
                ),
                property(
                    spa::sys::SPA_PROP_bluetoothOffloadActive,
                    Value::Bool(false),
                ),
                property(
                    spa::sys::SPA_PROP_params,
                    Value::Struct(vec![
                        Value::String(String::from("bluez5.autoswitch-routes")),
                        Value::Bool(true),
                    ]),
                ),
            ],
        }))
        .expect("serialises");
        assert_eq!(
            bluetooth_codec_from_pod(Pod::from_bytes(&props).expect("valid pod")),
            Some(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_AAC)
        );

        let write =
            bluetooth_codec_pod(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_LDAC).expect("serialises");
        assert_eq!(
            bluetooth_codec_from_pod(Pod::from_bytes(&write).expect("valid pod")),
            Some(spa::sys::SPA_BLUETOOTH_AUDIO_CODEC_LDAC)
        );
    }

    /// Oracle: a pod stores an id as its four bytes, so every codec number, the
    /// extremes included, reads back as itself.
    #[test]
    fn any_codec_write_reads_back() {
        let mut random = Xorshift(0x5eed_0006);
        let drawn = (0..1000).map(|_| random.next_u32());
        for codec in [0, u32::MAX].into_iter().chain(drawn) {
            let write = bluetooth_codec_pod(codec).expect("serialises");
            assert_eq!(
                bluetooth_codec_from_pod(Pod::from_bytes(&write).expect("valid pod")),
                Some(codec)
            );
        }
    }
}
