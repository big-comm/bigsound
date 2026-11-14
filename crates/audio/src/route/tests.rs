// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::pod::{property, serialize};

/// One output socket, for the tests that do not care what else it says.
fn socket(index: i32, device: i32, name: &str) -> Route {
    Route {
        index,
        device,
        direction: PortDirection::Output,
        name: String::from(name),
        description: String::from("Saída de linha"),
        volume: Volume::default(),
        available: Availability::Yes,
        priority: 9000,
        profiles: Vec::new(),
        devices: vec![device],
        latency_offset_ns: 0,
        codecs: None,
    }
}

/// What pipewire-pulse and WirePlumber store for notification sounds,
/// read and written back in the same shape.
#[test]
fn stored_level_round_trips() {
    let stored =
        Volume::from_stored(r#"{"mute":true,"volumes":[0.125,0.25],"channels":["FL","FR"]}"#)
            .expect("a stored level");
    assert_eq!(stored.channels, [0.125, 0.25]);
    assert!(stored.muted);
    assert_eq!(stored.positions, Volume::stereo(0.0).positions);
    assert_eq!(Volume::from_stored(&stored.stored()), Some(stored));
    let older = Volume::from_stored(r#"{"volume":0.5}"#).expect("one volume");
    assert_eq!((older.channels, older.muted), (vec![0.5, 0.5], false));
    for broken in ["", "[]", r#"{"volumes":[]}"#, r#"{"volumes":["loud"]}"#] {
        assert_eq!(Volume::from_stored(broken), None, "{broken}");
    }
}

/// The reader and the writer are one pair, and they have to agree about
/// every field or a volume write lands somewhere else on the card. Reading
/// back what we write is the cheapest way to keep them in step; the shape
/// is checked against the real server by the numbers in the commit that
/// added it.
#[test]
fn route_write_round_trips() {
    let quieter = Volume {
        channels: vec![0.088_725, 0.088_725],
        muted: true,
        positions: Vec::new(),
    };
    let speakers = socket(3, 4, "analog-output-lineout");
    let bytes = route_pod(&speakers, &quieter).expect("a route serialises");
    let read =
        route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses back");
    assert_eq!(read.index, speakers.index);
    assert_eq!(read.device, speakers.device);
    assert_eq!(read.direction, speakers.direction);
    assert_eq!(read.name, speakers.name);
    assert_eq!(read.volume, quieter);
}

/// No write goes past 153% or below silence, whichever way it is asked for.
#[test]
fn writes_stop_at_the_limit() {
    let stereo = Volume {
        channels: vec![1.0, 0.5],
        muted: false,
        positions: Vec::new(),
    };
    assert!((stereo.at_percent(400.0).percent() - 153.0).abs() < 0.01);
    assert!((stereo.at_percent(-5.0).percent()).abs() < 0.01);
    let wild = stereo.with_channels(&[9.0, -1.0, f32::NAN]);
    assert!((wild.percent() - 153.0).abs() < 0.01);
    assert_eq!(&wild.channels[1..], &[0.0, 0.0]);
}

/// Same for a node's own level, which is the other half of the write table.
#[test]
fn node_write_round_trips() {
    let volume = Volume {
        channels: vec![0.5, 0.25],
        muted: false,
        positions: Vec::new(),
    };
    let bytes = props_pod(&volume).expect("props serialise");
    let read = volume_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
    assert_eq!(read, volume);
}

/// The numbers here are this machine's, read out of `pw-dump` while the
/// applet showed 45%: the cube is the difference between a slider at 45%
/// and a slider at 9%.
#[test]
fn the_scale_is_cubic_both_ways() {
    let volume = Volume {
        channels: vec![0.088_725, 0.088_725],
        muted: false,
        positions: Vec::new(),
    };
    assert!(
        (volume.percent() - 44.60).abs() < 0.01,
        "got {}",
        volume.percent()
    );
    let louder = volume.at_percent(80.0);
    assert!((louder.percent() - 80.0).abs() < 0.01);
    assert!((f64::from(louder.channels[0]) - 0.512).abs() < 0.001);
}

/// Changing the level must not flatten a balance somebody set.
#[test]
fn balance_survives_level_change() {
    let lopsided = Volume {
        channels: vec![0.008, 0.064],
        muted: false,
        positions: Vec::new(),
    };
    let quieter = lopsided.at_percent(20.0);
    assert!((quieter.percent() - 20.0).abs() < 0.01);
    let ratio = f64::from(quieter.channels[1]) / f64::from(quieter.channels[0]);
    assert!((ratio - 8.0).abs() < 0.01, "the ratio moved: {ratio}");
}

/// **The two pairings this machine actually reports**, and getting either
/// wrong is a write that lands on another socket.
///
/// The graphics card pairs `profiles [1,4,5]` with `devices [4,5,6]`, one
/// device per profile. The internal card pairs `profiles [2,1]` with the
/// single `devices [4]`, because both of its profiles reach that socket
/// through the same profile-device. Read out of `pw-dump`, not derived.
#[test]
fn socket_profile_device_found_both_ways() {
    let hdmi = Route {
        profiles: vec![1, 4, 5],
        devices: vec![4, 5, 6],
        ..socket(0, 4, "hdmi-output-1")
    };
    assert_eq!(hdmi.device_in(1), 4);
    assert_eq!(hdmi.device_in(4), 5);
    assert_eq!(hdmi.device_in(5), 6);

    let lineout = Route {
        profiles: vec![2, 1],
        devices: vec![4],
        ..socket(3, 4, "analog-output-lineout")
    };
    assert_eq!(lineout.device_in(1), 4, "one device serves both profiles");
    assert_eq!(lineout.device_in(2), 4);

    // A profile the card never listed for this socket: the first device is
    // the only sound guess, and it is better than refusing to act.
    assert_eq!(lineout.device_in(99), 4);
}

/// Choosing a socket is a different write from setting its level, and it
/// carries no level at all: a card that was not using this socket has none
/// to send, and inventing one would change the volume as a side effect of
/// choosing where to listen.
#[test]
fn choosing_a_socket_carries_no_level() {
    let headphones = Route {
        profiles: vec![2, 1],
        devices: vec![4],
        ..socket(4, 4, "analog-output-headphones")
    };
    let bytes = route_choice_pod(&headphones, 1).expect("a choice serialises");
    let read =
        route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses back");
    assert_eq!(read.index, 4);
    assert_eq!(read.device, 4);
    assert_eq!(read.name, "analog-output-headphones");
    assert_eq!(
        read.volume,
        Volume::default(),
        "no level travelled with the choice"
    );
}

/// **A socket the card is only offering has no `device`, and requiring one
/// dropped every single offer.** `EnumRoute` sends `devices`; the active
/// `Route` sends both. This is the whole reason HDMI was invisible.
#[test]
fn offered_socket_parses_without_device() {
    let offered = Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
        id: spa::sys::SPA_PARAM_EnumRoute,
        properties: vec![
            property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(0)),
            property(
                spa::sys::SPA_PARAM_ROUTE_direction,
                Value::Id(spa::utils::Id(spa::sys::SPA_DIRECTION_OUTPUT)),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_name,
                Value::String(String::from("hdmi-output-1")),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_description,
                Value::String(String::from("HDMI / DisplayPort 2")),
            ),
            property(spa::sys::SPA_PARAM_ROUTE_priority, Value::Int(5800)),
            property(
                spa::sys::SPA_PARAM_ROUTE_available,
                Value::Id(spa::utils::Id(spa::sys::SPA_PARAM_AVAILABILITY_no)),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_profiles,
                Value::ValueArray(ValueArray::Int(vec![1, 4, 5])),
            ),
            property(
                spa::sys::SPA_PARAM_ROUTE_devices,
                Value::ValueArray(ValueArray::Int(vec![4, 5, 6])),
            ),
        ],
    });
    let bytes = serialize(&offered).expect("serialises");
    let read = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod"))
        .expect("an offered socket is still a route");
    assert_eq!(read.description, "HDMI / DisplayPort 2");
    assert_eq!(read.device, 4, "the first of the listed profile-devices");
    assert_eq!(read.available, Availability::No);
    assert_eq!(read.priority, 5800);
    assert_eq!(read.profiles, vec![1, 4, 5]);
}

/// **`unknown` is the common answer and it means "offer it".** Every USB
/// card on this machine says it about all four of its sockets; reading it as
/// absent would hide working hardware, which is the defect this whole item
/// exists to fix.
#[test]
fn unknown_availability_is_offered() {
    assert!(Availability::Unknown.worth_offering());
    assert!(Availability::Yes.worth_offering());
    assert!(
        !Availability::No.worth_offering(),
        "an empty jack is not a place the sound can come out of"
    );
}

/// From silence there is no ratio to keep, and dividing by it would put
/// every channel back at zero however far the slider was dragged.
#[test]
fn coming_up_from_silence_sets_every_channel() {
    let silent = Volume {
        channels: vec![0.0, 0.0],
        muted: false,
        positions: Vec::new(),
    };
    let audible = silent.at_percent(50.0);
    assert!((audible.percent() - 50.0).abs() < 0.01);
    assert_eq!(audible.channels.len(), 2);
}

/// An active HDMI route as `alsa-acp-device.c` builds it: the codec list
/// sits in the route's props, and only on sockets that can pass formats.
#[test]
fn hdmi_route_lists_its_formats() {
    let hdmi = |codecs: Option<Vec<u32>>| {
        let mut props = vec![
            property(spa::sys::SPA_PROP_mute, Value::Bool(false)),
            property(
                spa::sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(vec![1.0, 1.0])),
            ),
        ];
        if let Some(codecs) = codecs {
            props.push(property(
                spa::sys::SPA_PROP_iec958Codecs,
                Value::ValueArray(ValueArray::Id(
                    codecs.into_iter().map(spa::utils::Id).collect(),
                )),
            ));
        }
        let route = Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
            id: spa::sys::SPA_PARAM_Route,
            properties: vec![
                property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(2)),
                property(spa::sys::SPA_PARAM_ROUTE_device, Value::Int(5)),
                property(
                    spa::sys::SPA_PARAM_ROUTE_direction,
                    Value::Id(spa::utils::Id(spa::sys::SPA_DIRECTION_OUTPUT)),
                ),
                property(
                    spa::sys::SPA_PARAM_ROUTE_props,
                    Value::Object(Object {
                        type_: spa::sys::SPA_TYPE_OBJECT_Props,
                        id: spa::sys::SPA_PARAM_Route,
                        properties: props,
                    }),
                ),
            ],
        });
        let bytes = serialize(&route).expect("serialises");
        route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses")
    };
    // 99 is a codec this crate does not know; it is not offered.
    assert_eq!(
        hdmi(Some(vec![1, 3, 8, 99])).codecs,
        Some(vec![Iec958Codec::Pcm, Iec958Codec::Ac3, Iec958Codec::DtsHd])
    );
    assert_eq!(hdmi(None).codecs, None, "an analogue socket has no formats");
}

/// The write carries the formats and no level, and PCM stays on whatever
/// the caller asked for.
#[test]
fn formats_write_keeps_pcm() {
    let hdmi = socket(2, 5, "hdmi-output-1");
    let bytes = route_codecs_pod(
        &hdmi,
        &[Iec958Codec::Ac3, Iec958Codec::Dts, Iec958Codec::Ac3],
    )
    .expect("serialises");
    let read = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
    assert_eq!((read.index, read.device), (2, 5));
    assert_eq!(
        read.codecs,
        Some(vec![Iec958Codec::Pcm, Iec958Codec::Ac3, Iec958Codec::Dts])
    );
    assert_eq!(read.volume, Volume::default(), "no level travelled with it");
}
