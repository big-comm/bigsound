// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::pod::{property, serialize};
use crate::xorshift::Xorshift;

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
        base_volume: 1.0,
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
    let read = |carried| {
        let bytes = route_pod(&speakers, &quieter, carried).expect("a route serializes");
        route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses back")
    };
    let levels = read(Carried::Volumes);
    assert_eq!(levels.index, speakers.index);
    assert_eq!(levels.device, speakers.device);
    assert_eq!(levels.direction, speakers.direction);
    assert_eq!(levels.name, speakers.name);
    assert_eq!(levels.volume.channels, quieter.channels);
    // Each write carries its own part only, so a volume write right after a
    // mute leaves the mute as the card has it.
    assert!(!levels.volume.muted, "a volume write carries no mute");
    let mute = read(Carried::Mute);
    assert!(mute.volume.muted);
    assert!(
        mute.volume.channels.is_empty(),
        "a mute write carries no levels"
    );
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
    let bytes = props_pod(&volume, Carried::Volumes).expect("props serialize");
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

/// A socket's device in a profile is the one both lists share, never the
/// one at the profile's position: read out of `pw-dump` on this machine, the
/// graphics card lists HDMI 2 in ten profiles over three devices, and the
/// internal card's line out in two profiles over one.
#[test]
fn socket_device_is_shared_with_profile() {
    let hdmi = Route {
        profiles: vec![1, 5, 6, 8, 9, 11, 12, 13, 16, 17],
        devices: vec![1, 8, 9],
        ..socket(1, 1, "hdmi-output-1")
    };
    // Profile 5 opens devices 1 and 2; position would have said 8.
    assert_eq!(hdmi.device_in(&[1, 2]), 1);
    assert_eq!(hdmi.device_in(&[8]), 8);
    assert_eq!(hdmi.device_in(&[9]), 9);

    let lineout = Route {
        profiles: vec![2, 1],
        devices: vec![4],
        ..socket(3, 4, "analog-output-lineout")
    };
    assert_eq!(
        lineout.device_in(&[3, 4]),
        4,
        "one device serves both profiles"
    );
    assert_eq!(lineout.device_in(&[4]), 4);

    // A profile the card never described: the first device is the only
    // sound guess, and it is better than refusing to act.
    assert_eq!(lineout.device_in(&[]), 4);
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
    let bytes = route_choice_pod(&headphones, 4).expect("a choice serializes");
    let read =
        route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("and parses back");
    assert_eq!(read.index, 4);
    assert_eq!(read.device, 4);
    assert_eq!(read.name, "analog-output-headphones");
    assert_eq!(
        read.volume,
        Volume::default(),
        "no level traveled with the choice"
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

/// An active route as `alsa-acp-device.c` builds it, read back: a stereo level
/// at full, and `more` in its props.
fn active_route(more: Vec<spa::pod::Property>) -> Route {
    let mut props = vec![
        property(spa::sys::SPA_PROP_mute, Value::Bool(false)),
        property(
            spa::sys::SPA_PROP_channelVolumes,
            Value::ValueArray(ValueArray::Float(vec![1.0, 1.0])),
        ),
    ];
    props.extend(more);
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
}

/// The codec list sits in the route's props, and only on sockets that can
/// pass formats.
#[test]
fn hdmi_route_lists_its_formats() {
    let codecs = |ids: Vec<u32>| {
        vec![property(
            spa::sys::SPA_PROP_iec958Codecs,
            Value::ValueArray(ValueArray::Id(
                ids.into_iter().map(spa::utils::Id).collect(),
            )),
        )]
    };
    // 99 is a codec this crate does not know; it is not offered.
    assert_eq!(
        active_route(codecs(vec![1, 3, 8, 99])).codecs,
        Some(vec![Iec958Codec::Pcm, Iec958Codec::Ac3, Iec958Codec::DtsHd])
    );
    assert_eq!(
        active_route(Vec::new()).codecs,
        None,
        "an analogue socket has no formats"
    );
}

/// `volumeBase` is the level at which the card's own gain neither cuts nor
/// boosts, as `alsa-acp-device.c` puts it in a route's props; a card that
/// says nothing has a base of 1.0, as SPA's own default.
#[test]
fn route_reads_its_base_volume() {
    let base = property(spa::sys::SPA_PROP_volumeBase, Value::Float(0.42));
    assert!((active_route(vec![base]).base_volume - 0.42).abs() < f32::EPSILON);
    assert!((active_route(Vec::new()).base_volume - 1.0).abs() < f32::EPSILON);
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
    assert_eq!(read.volume, Volume::default(), "no level traveled with it");
}

/// Cases per property: enough to reach every channel count and both mute states
/// many times over, few enough to stay out of the way of the suite.
const CASES: usize = 1000;

/// The linear level a write may set at most.
fn loudest_level() -> f32 {
    Volume::level_of_percent(Volume::MAX_PERCENT)
}

/// A level as the server could hold it: one to eight channels, each between
/// `quietest` and the write limit, with or without the positions a stored level
/// can name.
fn drawn_volume(random: &mut Xorshift, quietest: f64) -> Volume {
    let count = 1 + random.below(8);
    let channels = (0..count)
        .map(|_| random.between(quietest, f64::from(loudest_level())) as f32)
        .collect();
    let positions = if random.coin() {
        (0..count)
            .map(|_| NAMED_POSITIONS[random.below(NAMED_POSITIONS.len())])
            .collect()
    } else {
        Vec::new()
    };
    Volume {
        channels,
        muted: random.coin(),
        positions,
    }
}

/// Any gain, a finite float at or above silence: the pods carry the bits, so
/// the reader owes back the very value whatever it is.
fn drawn_gain(random: &mut Xorshift) -> f32 {
    loop {
        let value = f32::from_bits(random.next_u32()).abs();
        if value.is_finite() {
            return value;
        }
    }
}

/// A node's `Props` without `channelVolumes`, as a node that keeps no level
/// sends it, is no level at all rather than a level of zero.
#[test]
fn props_without_levels_read_none() {
    let bytes = serialize(&Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: spa::sys::SPA_PARAM_Props,
        properties: vec![property(spa::sys::SPA_PROP_mute, Value::Bool(true))],
    }))
    .expect("a mute serializes");
    assert_eq!(
        volume_from_pod(Pod::from_bytes(&bytes).expect("valid pod")),
        None
    );
}

/// Levels that are no gain are not read as a level: not on a node, not on
/// its monitor ports, not on a card's route. Oracle: a gain is a finite linear
/// factor at or above silence; the writers send what they are given.
#[test]
fn non_gain_levels_refused() {
    let cases: [(&[f32], bool); 6] = [
        (&[0.5, 0.25], true),
        (&[0.0, -0.0, 3.0], true),
        (&[0.5, f32::NAN], false),
        (&[f32::INFINITY], false),
        (&[0.5, -0.1], false),
        (&[f32::NEG_INFINITY, 0.5], false),
    ];
    for (levels, kept) in cases {
        let volume = Volume {
            channels: levels.to_vec(),
            muted: false,
            positions: Vec::new(),
        };
        let read: &[f32] = if kept { levels } else { &[] };

        let node = props_pod(&volume, Carried::Volumes).expect("a level serializes");
        let node = volume_from_pod(Pod::from_bytes(&node).expect("valid pod"));
        assert_eq!(
            node.map(|node| node.channels),
            kept.then(|| levels.to_vec()),
            "node level {levels:?}"
        );

        let monitor = monitor_props_pod(&volume, Carried::Volumes).expect("a level serializes");
        let monitor = monitor_volume_from_pod(Pod::from_bytes(&monitor).expect("valid pod"));
        assert_eq!(
            monitor.map(|monitor| monitor.channels),
            kept.then(|| levels.to_vec()),
            "monitor level {levels:?}"
        );

        let bytes = route_pod(&socket(3, 4, "analog-output"), &volume, Carried::Volumes)
            .expect("a route serializes");
        let route = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!(route.volume.channels, read, "route level {levels:?}");
    }
}

/// Oracle: serde_json writes an f32 widened to f64, which is exact, as the
/// shortest decimal that parses back to that f64, so reading it and narrowing
/// again is the identity.
#[test]
fn any_stored_level_reads_back() {
    let mut random = Xorshift(0x5eed_0001);
    for _ in 0..CASES {
        let volume = drawn_volume(&mut random, 0.0);
        let stored = volume.stored();
        assert_eq!(Volume::from_stored(&stored), Some(volume), "{stored}");
    }
}

/// Oracle: the level is kept as an f32, which rounds to within half an
/// epsilon; a cube root divides a relative error by three, and the f64
/// arithmetic around it is nine orders finer. So a percentage comes back within
/// a third of an f32 epsilon of itself, and a level, already an f32, rounds
/// back to exactly itself.
#[test]
fn percent_and_level_invert() {
    let mut random = Xorshift(0x5eed_0002);
    let tolerance = f64::from(f32::EPSILON) / 3.0;
    for _ in 0..CASES {
        let percent = random.between(0.0, Volume::MAX_PERCENT);
        let back = Volume::percent_of_level(Volume::level_of_percent(percent));
        assert!(
            (back - percent).abs() <= percent * tolerance,
            "{percent}% came back as {back}%"
        );
        let level = random.between(0.0, f64::from(loudest_level())) as f32;
        let back = Volume::level_of_percent(Volume::percent_of_level(level));
        assert_eq!(back, level, "level {level}");
    }
}

/// A slider between 1% and the limit over channels no quieter than a
/// millionth, so every scaled channel stays in f32's normal range. Oracle: the
/// loudest channel lands on the requested level exactly, which the inverse above
/// bounds; every other channel is one f32 rounding of an exact product, half an
/// epsilon, and its ratio to the loudest carries that one rounding.
#[test]
fn any_level_change_keeps_the_balance() {
    let mut random = Xorshift(0x5eed_0003);
    let tolerance = f64::from(f32::EPSILON);
    let loudest =
        |volume: &Volume| f64::from(volume.channels.iter().copied().fold(0.0_f32, f32::max));
    for _ in 0..CASES {
        let before = drawn_volume(&mut random, 1e-6);
        let percent = random.between(1.0, Volume::MAX_PERCENT);
        let after = before.at_percent(percent);
        assert!(
            (after.percent() - percent).abs() <= percent * tolerance / 3.0,
            "{before:?} at {percent}% reads {}%",
            after.percent()
        );
        assert_eq!(
            (after.muted, &after.positions),
            (before.muted, &before.positions)
        );
        for (old, new) in before.channels.iter().zip(&after.channels) {
            let was = f64::from(*old) / loudest(&before);
            let is = f64::from(*new) / loudest(&after);
            assert!(
                (is - was).abs() <= was * tolerance,
                "{before:?} at {percent}%: ratio {was} became {is}"
            );
        }
    }
}

/// A route the pods can carry: any numbers, either direction, and a name of
/// any characters but NUL, which ends a string in a pod.
fn drawn_route(random: &mut Xorshift) -> Route {
    const LETTERS: [char; 12] = ['a', 'Z', '0', '9', '-', '_', '.', ':', ' ', 'ç', 'ã', '😀'];
    let name: String = (0..random.below(25))
        .map(|_| LETTERS[random.below(LETTERS.len())])
        .collect();
    let direction = if random.coin() {
        PortDirection::Input
    } else {
        PortDirection::Output
    };
    Route {
        direction,
        ..socket(
            i32::from_ne_bytes(random.next_u32().to_ne_bytes()),
            i32::from_ne_bytes(random.next_u32().to_ne_bytes()),
            &name,
        )
    }
}

/// Oracle: a pod stores ints, longs and floats as their bytes and strings as
/// UTF-8, so every field a writer sets reads back as itself. The writers send no
/// channel positions, so none come back.
#[test]
fn any_level_pod_reads_back() {
    let mut random = Xorshift(0x5eed_0004);
    for _ in 0..CASES {
        let volume = Volume {
            channels: (0..1 + random.below(8))
                .map(|_| drawn_gain(&mut random))
                .collect(),
            muted: random.coin(),
            positions: Vec::new(),
        };

        let levels = Volume {
            muted: false,
            ..volume.clone()
        };
        let node = props_pod(&volume, Carried::Volumes).expect("a level serializes");
        let node = volume_from_pod(Pod::from_bytes(&node).expect("valid pod"));
        assert_eq!(node.as_ref(), Some(&levels));

        let monitor = monitor_props_pod(&volume, Carried::Volumes).expect("a level serializes");
        let monitor = monitor_volume_from_pod(Pod::from_bytes(&monitor).expect("valid pod"));
        assert_eq!(monitor.as_ref(), Some(&levels));

        let socket = drawn_route(&mut random);
        let bytes = route_pod(&socket, &volume, Carried::Mute).expect("a route serializes");
        let back = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!(back.volume.muted, volume.muted);
        let bytes = route_pod(&socket, &volume, Carried::Volumes).expect("a route serializes");
        let back = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!(
            (
                back.index,
                back.device,
                back.direction,
                &back.name,
                &back.volume
            ),
            (
                socket.index,
                socket.device,
                socket.direction,
                &socket.name,
                &levels
            )
        );

        let nanos = i64::from_ne_bytes(
            (u64::from(random.next_u32()) << 32 | u64::from(random.next_u32())).to_ne_bytes(),
        );
        let bytes = route_latency_pod(&socket, nanos).expect("a delay serializes");
        let back = route_from_pod(Pod::from_bytes(&bytes).expect("valid pod")).expect("parses");
        assert_eq!((back.index, back.latency_offset_ns), (socket.index, nanos));
    }
}
