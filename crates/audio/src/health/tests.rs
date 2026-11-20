// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use spa::pod::{Object, Property, PropertyFlags};
use spa::utils::Fraction;

fn block(id: u32, signal: i64, awake: i64, finish: i64, xruns: u32) -> Block {
    Block {
        id,
        name: format!("node-{id}"),
        signal,
        awake,
        finish,
        xruns,
    }
}

fn cycle(driver: Block, followers: Vec<Block>, xruns: u32) -> Cycle {
    Cycle {
        xruns,
        load: 0.25,
        quantum: 1024,
        rate: 48_000,
        driver: Some(driver),
        followers,
    }
}

fn health_of(cycles: &[Cycle]) -> Health {
    summarise(cycles, Duration::from_secs(5), &Names::default())
}

/// A block's nine fields as `spa/param/profiler.h` declares them.
fn block_value(id: i32, name: &str, timings: [i64; 3], xruns: i32) -> Value {
    let [signal, awake, finish] = timings;
    Value::Struct(vec![
        Value::Int(id),
        Value::String(name.into()),
        Value::Long(0),
        Value::Long(signal),
        Value::Long(awake),
        Value::Long(finish),
        Value::Int(0),
        Value::Fraction(Fraction {
            num: 1024,
            denom: 48_000,
        }),
        Value::Int(xruns),
    ])
}

/// A profiler object as `module-profiler` builds it: info, clock, a driver
/// block and the followers.
fn profiler_object(xruns: i32, driver: Value, followers: Vec<Value>) -> Value {
    let loads_and_xruns = Value::Struct(vec![
        Value::Long(1),
        Value::Float(0.1),
        Value::Float(0.2),
        Value::Float(0.3),
        Value::Int(xruns),
    ]);
    let clock = Value::Struct(vec![
        Value::Int(0),
        Value::Int(1),
        Value::String("clock".into()),
        Value::Long(0),
        Value::Fraction(Fraction {
            num: 1,
            denom: 48_000,
        }),
        Value::Long(0),
        Value::Long(1024),
    ]);
    let mut properties = vec![
        (spa::sys::SPA_PROFILER_info, loads_and_xruns),
        (spa::sys::SPA_PROFILER_clock, clock),
        (spa::sys::SPA_PROFILER_driverBlock, driver),
    ];
    properties.extend(
        followers
            .into_iter()
            .map(|follower| (spa::sys::SPA_PROFILER_followerBlock, follower)),
    );
    Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Profiler,
        id: 0,
        properties: properties
            .into_iter()
            .map(|(key, value)| Property {
                key,
                flags: PropertyFlags::empty(),
                value,
            })
            .collect(),
    })
}

/// 1024 frames at 48 kHz is 21.3 ms, and a node busy for half of that is
/// 0.5: arithmetic checkable by hand against `pw-top`'s `B/Q`.
#[test]
fn ratios_match_pw_top() {
    let period = period_seconds(1024, 48_000).unwrap();
    assert!((period - 0.021_333).abs() < 1e-5, "{period}");
    let node = block(1, 1_000, 2_000, 2_000 + 10_666_000, 0);
    let busy = busy_ratio(&node, period).unwrap();
    assert!((busy - 0.5).abs() < 0.01, "{busy}");
}

/// A graph with no clock has no period, and a node not scheduled no time.
#[test]
fn clockless_idle_have_none() {
    assert_eq!(period_seconds(0, 48_000), None);
    assert_eq!(period_seconds(1024, 0), None);
    assert_eq!(busy_ratio(&block(1, 1, 2, 3, 0), 0.0), None);
    assert_eq!(busy_nanoseconds(&block(1, 0, 0, 0, 0)), None);
    assert_eq!(busy_nanoseconds(&block(1, 10, 20, 30, 0)), Some(10));
}

/// The counters are running totals: the window's count is its last minus
/// its first, per driver, so two drivers' counts never subtract from each
/// other.
#[test]
fn window_counts_own_interruptions() {
    let health = health_of(&[
        cycle(block(1, 100, 200, 300, 4_000), vec![], 9_000),
        cycle(block(2, 100, 200, 300, 0), vec![], 50),
        cycle(block(1, 100, 200, 300, 4_002), vec![], 9_003),
        cycle(block(2, 100, 200, 300, 0), vec![], 51),
    ]);
    assert_eq!(health.xruns, 4);
    assert_eq!(health.nodes[0].id, 1);
    assert_eq!(health.nodes[0].xruns, 2);
}

/// The worst cycle decides: one block in five seconds is the click.
#[test]
fn worst_cycle_is_reported() {
    let health = health_of(&[
        cycle(block(1, 100, 200, 1_200, 0), vec![], 0),
        cycle(block(1, 100, 200, 9_200, 0), vec![], 0),
        cycle(block(1, 100, 200, 1_300, 0), vec![], 0),
    ]);
    assert_eq!(health.nodes[0].worst_busy, Some(9_000));
}

/// The registry's words beat the node's own name.
#[test]
fn readable_name_wins() {
    let names = Names {
        words: HashMap::from([(1, String::from("Redução de ruído"))]),
        bluetooth: HashSet::new(),
    };
    let health = summarise(
        &[cycle(block(1, 100, 200, 300, 0), vec![], 0)],
        Duration::from_secs(1),
        &names,
    );
    assert_eq!(health.nodes[0].name, "Redução de ruído");
}

/// The period and the time taken come from the same cycle: the overrun ran
/// at 1024 frames (21.3 ms) and took 29.1 ms while the last cycle ran at
/// 2048 (42.7 ms); pairing the two would claim no overrun.
#[test]
fn period_comes_from_overrun_cycle() {
    let tight = Cycle {
        quantum: 1024,
        rate: 48_000,
        driver: Some(block(1, 10, 20, 30, 0)),
        followers: vec![block(2, 10, 20, 29_100_020, 26)],
        ..Cycle::default()
    };
    let roomy = Cycle {
        quantum: 2048,
        rate: 48_000,
        driver: Some(block(1, 10, 20, 30, 0)),
        followers: vec![block(2, 10, 20, 1_000_020, 26)],
        ..Cycle::default()
    };
    let mut first = tight.clone();
    first.followers[0].xruns = 0;
    match cause_of(&health_of(&[first, tight, roomy]), None) {
        Cause::Processing {
            period_ms,
            took_ms,
            xruns,
            ..
        } => {
            assert!((period_ms - 21.3).abs() < 0.1, "{period_ms}");
            assert!((took_ms - 29.1).abs() < 0.1, "{took_ms}");
            assert_eq!(xruns, 26);
        }
        other => panic!("{other:?}"),
    }
}

/// A late driver blames its device, and the registry's `device.api` tells
/// a Bluetooth one apart.
#[test]
fn late_driver_blames_device() {
    let late = [
        cycle(block(1, 10, 20, 30, 0), vec![], 0),
        cycle(block(1, 10, 20, 30, 5), vec![], 5),
    ];
    assert!(matches!(
        cause_of(&health_of(&late), None),
        Cause::Device { xruns: 5, .. }
    ));
    let names = Names {
        words: HashMap::new(),
        bluetooth: HashSet::from([1]),
    };
    assert!(matches!(
        cause_of(&summarise(&late, Duration::from_secs(5), &names), None),
        Cause::Bluetooth { xruns: 5, .. }
    ));
}

/// A clean window says so, power saving is only a suspicion, and
/// interruptions nobody owns are still reported.
#[test]
fn clean_window_and_unattributed() {
    let clean = health_of(&[
        cycle(block(1, 10, 20, 30, 0), vec![], 0),
        cycle(block(1, 10, 20, 30, 0), vec![], 0),
    ]);
    assert_eq!(cause_of(&clean, None), Cause::Nothing);
    assert_eq!(cause_of(&clean, Some(0)), Cause::Nothing);
    assert_eq!(cause_of(&clean, Some(10)), Cause::PowerSave { seconds: 10 });
    let busy = health_of(&[
        cycle(block(1, 10, 20, 30, 0), vec![], 0),
        cycle(block(1, 10, 20, 30, 0), vec![], 4),
    ]);
    assert_eq!(cause_of(&busy, Some(10)), Cause::Unattributed { xruns: 4 });
}

/// The bytes the server sends, a struct holding one object per driver, read
/// back into a cycle each.
#[test]
fn profiler_message_reads_per_driver() {
    let message = Value::Struct(vec![
        profiler_object(
            9_001,
            block_value(7, "alsa_output.pci", [100, 200, 21_000_000], 3),
            vec![block_value(8, "effect.noise", [210, 220, 23_100_000], 5)],
        ),
        profiler_object(
            12,
            block_value(9, "alsa_input.usb", [100, 200, 300], 0),
            Vec::new(),
        ),
    ]);
    let cycles = cycles_from(&crate::pod::serialize(&message).unwrap());
    assert_eq!(cycles.len(), 2);
    let first = &cycles[0];
    assert_eq!(
        (first.xruns, first.quantum, first.rate),
        (9_001, 1024, 48_000)
    );
    assert!((first.load - 0.1).abs() < 1e-6);
    let driver = first.driver.as_ref().expect("the driver block");
    assert_eq!(
        (driver.id, driver.name.as_str(), driver.xruns),
        (7, "alsa_output.pci", 3)
    );
    assert_eq!(first.followers.len(), 1);
    assert_eq!(first.followers[0].finish, 23_100_000);
    assert_eq!(first.followers[0].xruns, 5);
    assert_eq!(cycles[1].driver.as_ref().map(|block| block.id), Some(9));
}

/// What is not a profiler object reads as no cycle, never as an empty one,
/// which would look like a healthy machine.
#[test]
fn foreign_pod_is_no_cycle() {
    assert!(cycles_from(&[]).is_empty());
    let other = Value::Object(Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Props,
        id: 0,
        properties: Vec::new(),
    });
    assert!(cycles_from(&crate::pod::serialize(&other).unwrap()).is_empty());
    assert!(cycles_from(&crate::pod::serialize(&Value::Int(4)).unwrap()).is_empty());
}
