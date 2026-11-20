use super::*;

/// The reported failure: a few seconds without talking and the capture was
/// back at maximum. Room tone at a calibrated volume is 60-75 dB under the
/// target, which no remaining boost can reach: asking for it pins the
/// actuator at its ceiling until somebody speaks again.
#[test]
fn unreachable_room_tone_is_ignored() {
    let config = Config {
        target_speech_dbfs: -12.0,
        // What is left in the actuator once a calibration has already put
        // the volume where this person's voice lands.
        max_boost_db: 16.8,
        ..Config::default()
    };
    let mut policy = GainPolicy::new(None, config).unwrap();
    let room = Features {
        speech_dbfs: -75.0,
        noise_dbfs: -104.0,
        snr_db: 29.0,
        speech_probability: 1.0,
        ..voice()
    };
    let mut state = "";
    for _ in 0..200 {
        state = policy.update(&room, 0.05).unwrap().state;
    }
    assert_eq!(state, "frozen_no_trusted_speech");
    assert!(policy.current_gain_db().abs() < 0.01, "it boosted the room");
}

fn hw() -> Hardware {
    Hardware {
        device_epoch: "usb-test:epoch-1".into(),
        gain_db: 12.0,
        min_db: 0.0,
        max_db: 30.0,
        step_db: 1.5,
        verified_before_adc: true,
        writable_and_readable: true,
        raw_clip_meter_verified: true,
    }
}
fn voice() -> Features {
    Features {
        speech_dbfs: -35.0,
        noise_dbfs: -70.0,
        raw_clip_fraction: 0.0,
        speech_probability: 0.95,
        snr_db: 25.0,
        muted: false,
        far_end_only: false,
        unreliable_double_talk: false,
        discontinuity: false,
    }
}
fn policy(with_hw: bool) -> GainPolicy {
    GainPolicy::new(with_hw.then(hw), Config::default()).unwrap()
}
fn run(p: &mut GainPolicy, f: &Features, n: usize) -> Vec<Decision> {
    (0..n).map(|_| p.update(f, 0.01).unwrap()).collect()
}
fn quiet_request() -> (GainPolicy, HardwareRequest) {
    let mut p = policy(true);
    let f = Features {
        speech_dbfs: -42.0,
        ..voice()
    };
    for _ in 0..500 {
        if let Some(req) = p.update(&f, 0.01).unwrap().hardware_request {
            return (p, req);
        }
    }
    panic!("no quiet-speech request");
}

#[test]
fn tracking_continues_between_syllables() {
    // Measured on this project's own hardware, someone speaking normally into
    // the microphone: 6 of 195 frames cleared the trusted-speech bar. A gain
    // that may only move on those frames crawls: 8.6 dB of correction took
    // minutes, so moving the target slider looked like it did nothing at all.
    let cfg = Config {
        speech_hold_s: 0.1,
        max_boost_db: 28.0,
        ..Config::default()
    };
    let clean = Features {
        noise_dbfs: -90.0,
        ..voice()
    }; // no noise-ceiling clamp
    let speech = Features {
        speech_dbfs: -35.0,
        ..clean
    };
    let gap = Features {
        speech_probability: 0.0,
        snr_db: 3.0,
        ..speech
    };
    let mut p = GainPolicy::new(None, cfg).unwrap();
    // `run` steps 10 ms per frame: 0.12 s of trusted speech (barely past
    // speech_hold_s), then 0.88 s that is not, 36 times.
    for _ in 0..36 {
        run(&mut p, &speech, 12);
        run(&mut p, &gap, 88);
    }
    assert!(
        p.gain_db > 9.0,
        "36 s of conversation only reached {}",
        p.gain_db
    );
    // A real pause still stops it: the release window is not a licence to
    // keep moving through silence.
    let held = p.gain_db;
    run(&mut p, &gap, 600);
    assert!(
        (p.gain_db - held).abs() < 1.5,
        "kept moving in silence: {held} → {}",
        p.gain_db
    );
}

#[test]
fn silence_never_pumps() {
    let mut p = policy(true);
    run(
        &mut p,
        &Features {
            speech_probability: 0.0,
            ..voice()
        },
        3000,
    );
    assert_eq!(p.gain_db, 0.0);
    assert!(p.pending.is_none());
}

#[test]
fn far_end_or_double_talk_freezes() {
    for f in [
        Features {
            far_end_only: true,
            ..voice()
        },
        Features {
            unreliable_double_talk: true,
            ..voice()
        },
    ] {
        let mut p = policy(true);
        run(&mut p, &f, 1000);
        assert_eq!(p.gain_db, 0.0);
        assert!(p.pending.is_none());
    }
}

#[test]
fn manual_lock_requires_rearm() {
    let mut p = policy(true);
    p.user_changed_gain();
    run(&mut p, &voice(), 10000);
    assert_eq!(p.gain_db, 0.0);
    assert!(p.manual_hold);
    p.rearm();
    run(&mut p, &voice(), 100);
    assert!(p.gain_db > 0.0);
}

#[test]
fn mute_never_changes_hardware_or_unmutes() {
    let mut p = policy(true);
    let ds = run(
        &mut p,
        &Features {
            muted: true,
            raw_clip_fraction: 0.1,
            ..voice()
        },
        3000,
    );
    assert!(ds.iter().all(|d| d.mute && d.hardware_request.is_none()));
    assert_eq!(p.gain_db, 0.0);
    assert_eq!(p.hardware.as_ref().unwrap().gain_db, 12.0);
}

#[test]
fn digital_gain_slew_and_cap() {
    // voice() is -35 dBFS (12 dB below the -23 target): the level sits 10 dB
    // outside the 2 dB comfort zone, so the rate stays well under the ceiling
    // and never exceeds `rise_ceil_db_per_s * dt`. Gain is capped at max_boost.
    let c = Config::default();
    let per_frame_max = c.rise_ceil_db_per_s * 0.01 + 1e-6;
    let mut p = policy(false);
    let ds = run(&mut p, &voice(), 10000);
    let mut last = 0.0;
    for d in ds {
        assert!(d.digital_gain_db - last <= per_frame_max);
        assert!(d.digital_gain_db <= 12.0);
        last = d.digital_gain_db;
    }
}

#[test]
fn comfort_zone_level_left_alone() {
    // Speech 1 dB below target sits inside the 2 dB comfort zone: the gain must
    // not chase it, so natural vocal dynamics and intonation pass untouched.
    let mut p = policy(false);
    run(
        &mut p,
        &Features {
            speech_dbfs: -24.0,
            ..voice()
        },
        3000,
    );
    assert!(
        p.gain_db.abs() < 0.5,
        "in-zone level moved the gain: {}",
        p.gain_db
    );
}

#[test]
fn rate_grows_with_distance_from_target() {
    // A whisper (far outside the zone) must be corrected much faster than a level
    // only just outside it: the non-linear rate law, not a fixed slew.
    let frames = 120; // 1.2 s: past speech_hold, still climbing
    let cfg = Config {
        max_boost_db: 28.0,
        ..Config::default()
    };
    let clean = Features {
        noise_dbfs: -90.0,
        ..voice()
    }; // no noise-ceiling clamp
    let mut whisper = GainPolicy::new(None, cfg).unwrap();
    run(
        &mut whisper,
        &Features {
            speech_dbfs: -60.0,
            ..clean
        },
        frames,
    );
    let mut mild = GainPolicy::new(None, cfg).unwrap();
    run(
        &mut mild,
        &Features {
            speech_dbfs: -30.0,
            ..clean
        },
        frames,
    );
    assert!(
        whisper.gain_db > mild.gain_db + 2.0,
        "whisper {} should climb faster than mild {}",
        whisper.gain_db,
        mild.gain_db
    );
}

#[test]
fn noise_ceiling() {
    let mut p = policy(false);
    run(
        &mut p,
        &Features {
            noise_dbfs: -40.0,
            ..voice()
        },
        1000,
    );
    // Noise at -40 caps desired at noise_ceiling - noise = -10 dB; the gain cuts
    // toward it and settles at the comfort-zone edge (~ -10 + deadband = -6),
    // i.e. it reduces gain rather than boosting the noise floor.
    assert!(p.gain_db <= -5.0);
}

#[test]
fn single_cough_leaves_hardware_alone() {
    let mut p = policy(true);
    run(
        &mut p,
        &Features {
            speech_probability: 0.0,
            ..voice()
        },
        300,
    );
    p.update(
        &Features {
            raw_clip_fraction: 0.1,
            ..voice()
        },
        0.01,
    )
    .unwrap();
    run(
        &mut p,
        &Features {
            speech_probability: 0.0,
            ..voice()
        },
        300,
    );
    assert!(p.pending.is_none());
    assert_eq!(p.hardware.as_ref().unwrap().gain_db, 12.0);
}

#[test]
fn persistent_clip_reduces_hardware() {
    let mut p = policy(true);
    let ds = run(
        &mut p,
        &Features {
            raw_clip_fraction: 0.1,
            speech_probability: 0.0,
            ..voice()
        },
        220,
    );
    let req = ds.into_iter().find_map(|d| d.hardware_request).unwrap();
    assert_eq!(req.requested_db, 10.5);
    let old = p.gain_db;
    assert!(p.acknowledge(req.request_id, &req.device_epoch, 10.5, true));
    assert_eq!(p.gain_db, old); // do not undo a protective reduction
}

#[test]
fn software_volume_never_counts_as_analog() {
    let mut p = GainPolicy::new(
        Some(Hardware {
            verified_before_adc: false,
            ..hw()
        }),
        Config::default(),
    )
    .unwrap();
    run(
        &mut p,
        &Features {
            raw_clip_fraction: 0.1,
            ..voice()
        },
        1000,
    );
    assert!(p.pending.is_none());
}

#[test]
fn gain_up_ack_compensates_actual_delta() {
    let (mut p, req) = quiet_request();
    let previous = p.gain_db;
    assert!(p.acknowledge(req.request_id, &req.device_epoch, req.requested_db, true));
    assert!((p.gain_db - (previous - 1.5)).abs() < 1e-6);
}

#[test]
fn stale_epoch_or_nonce_rejected() {
    let (mut p, req) = quiet_request();
    assert!(!p.acknowledge(req.request_id, "new-device", req.requested_db, true));
    assert!(!p.acknowledge(
        req.request_id + 1,
        &req.device_epoch,
        req.requested_db,
        true
    ));
    assert!(p.pending.is_some());
}

#[test]
fn wrong_readback_disables_hardware() {
    let (mut p, req) = quiet_request();
    assert!(!p.acknowledge(req.request_id, &req.device_epoch, 15.0, true));
    assert!(p.hardware_failed);
}

#[test]
fn timeout_disables_hardware() {
    let (mut p, req) = quiet_request();
    run(&mut p, &voice(), 200);
    assert!(p.hardware_failed);
    assert!(!p.acknowledge(req.request_id, &req.device_epoch, req.requested_db, true));
}

#[test]
fn discontinuity_cancels_pending() {
    let (mut p, req) = quiet_request();
    p.update(
        &Features {
            discontinuity: true,
            ..voice()
        },
        0.01,
    )
    .unwrap();
    assert!(p.pending.is_none());
    assert!(!p.acknowledge(req.request_id, &req.device_epoch, req.requested_db, true));
}

#[test]
fn hardware_requests_two_seconds_apart() {
    let mut p = policy(true);
    let f = Features {
        speech_dbfs: -42.0,
        ..voice()
    };
    let mut times = Vec::new();
    for _ in 0..2000 {
        if let Some(r) = p.update(&f, 0.01).unwrap().hardware_request {
            times.push(p.time);
            p.acknowledge(r.request_id, &r.device_epoch, r.requested_db, true);
        }
    }
    assert!(times.len() >= 2);
    assert!(times.windows(2).all(|w| w[1] - w[0] >= 2.0));
}

#[test]
fn invalid_features_and_dt() {
    for val in [f64::NAN, f64::INFINITY, -1.0, 0.0, 0.2] {
        assert!(policy(false).update(&voice(), val).is_err());
    }
    for f in [
        Features {
            speech_dbfs: f64::NAN,
            ..voice()
        },
        Features {
            raw_clip_fraction: 1.1,
            ..voice()
        },
        Features {
            speech_probability: -0.1,
            ..voice()
        },
    ] {
        assert!(policy(false).update(&f, 0.01).is_err());
    }
}

#[test]
fn invalid_hardware_and_configuration() {
    for h in [
        Hardware {
            step_db: 10.0,
            ..hw()
        },
        Hardware {
            gain_db: 100.0,
            ..hw()
        },
        Hardware {
            gain_db: f64::NAN,
            ..hw()
        },
    ] {
        assert!(GainPolicy::new(Some(h), Config::default()).is_err());
    }
    assert!(
        GainPolicy::new(
            None,
            Config {
                rise_db_per_s: -1.0,
                ..Config::default()
            }
        )
        .is_err()
    );
    assert!(
        GainPolicy::new(
            None,
            Config {
                manual_hold_requires_rearm: false,
                ..Config::default()
            }
        )
        .is_err()
    );
}

#[test]
fn reset_device_requires_new_instance() {
    let (_old, req) = quiet_request();
    let mut new = GainPolicy::new(
        Some(Hardware {
            device_epoch: "epoch-2".into(),
            ..hw()
        }),
        Config::default(),
    )
    .unwrap();
    assert!(!new.acknowledge(req.request_id, &req.device_epoch, req.requested_db, true));
    assert_eq!(new.gain_db, 0.0);
}
#[test]
fn negative_tracking_release_is_rejected() {
    assert!(
        GainPolicy::new(
            None,
            Config {
                track_release_s: -1.0,
                ..Config::default()
            }
        )
        .is_err()
    );
}

#[test]
fn discontinuity_drops_release_keeps_manual_hold() {
    let mut p = policy(false);
    run(&mut p, &voice(), 200);
    p.interrupt_tracking();
    let silent = Features {
        speech_probability: 0.0,
        ..voice()
    };
    assert_eq!(
        p.update(&silent, 0.05).unwrap().state,
        "frozen_no_trusted_speech"
    );
    p.user_changed_gain();
    p.interrupt_tracking();
    assert_eq!(p.update(&voice(), 0.05).unwrap().state, "manual_hold");
}

#[test]
fn external_window_bounds_the_integrator_itself() {
    let mut p = policy(false);
    p.set_external_gain_bounds(-3.0, 2.0).unwrap();
    run(&mut p, &voice(), 2000);
    assert!(p.current_gain_db() <= 2.0);
    p.set_external_gain_bounds(-2.0, 1.0).unwrap();
    assert!(p.current_gain_db() <= 1.0);
}
