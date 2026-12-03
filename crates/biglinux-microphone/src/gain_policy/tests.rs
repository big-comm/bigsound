use super::*;

/// Room tone at a calibrated volume is 60-75 dB under the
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
    let mut policy = GainPolicy::new(config).unwrap();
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

fn voice() -> Features {
    Features {
        speech_dbfs: -35.0,
        noise_dbfs: -70.0,
        speech_probability: 0.95,
        snr_db: 25.0,
        muted: false,
        far_end_only: false,
        unreliable_double_talk: false,
        discontinuity: false,
    }
}
fn policy() -> GainPolicy {
    GainPolicy::new(Config::default()).unwrap()
}
fn run(p: &mut GainPolicy, f: &Features, n: usize) -> Vec<Decision> {
    (0..n).map(|_| p.update(f, 0.01).unwrap()).collect()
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
    let mut p = GainPolicy::new(cfg).unwrap();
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
    // A real pause still stops it: the release window is not a license to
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
    let mut p = policy();
    run(
        &mut p,
        &Features {
            speech_probability: 0.0,
            ..voice()
        },
        3000,
    );
    assert_eq!(p.gain_db, 0.0);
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
        let mut p = policy();
        run(&mut p, &f, 1000);
        assert_eq!(p.gain_db, 0.0);
    }
}

#[test]
fn manual_lock_requires_rearm() {
    let mut p = policy();
    p.user_changed_gain();
    run(&mut p, &voice(), 10000);
    assert_eq!(p.gain_db, 0.0);
    assert!(p.manual_hold);
    p.rearm();
    run(&mut p, &voice(), 100);
    assert!(p.gain_db > 0.0);
}

#[test]
fn mute_never_unmutes() {
    let mut p = policy();
    let ds = run(
        &mut p,
        &Features {
            muted: true,
            ..voice()
        },
        3000,
    );
    assert!(ds.iter().all(|d| d.mute));
    assert_eq!(p.gain_db, 0.0);
}

#[test]
fn digital_gain_slew_and_cap() {
    // voice() is -35 dBFS (12 dB below the -23 target): the level sits 10 dB
    // outside the 2 dB comfort zone, so the rate stays well under the ceiling
    // and never exceeds `rise_ceil_db_per_s * dt`. Gain is capped at max_boost.
    let c = Config::default();
    let per_frame_max = c.rise_ceil_db_per_s * 0.01 + 1e-6;
    let mut p = policy();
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
    let mut p = policy();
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
    let mut whisper = GainPolicy::new(cfg).unwrap();
    run(
        &mut whisper,
        &Features {
            speech_dbfs: -60.0,
            ..clean
        },
        frames,
    );
    let mut mild = GainPolicy::new(cfg).unwrap();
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
    let mut p = policy();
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
fn invalid_features_and_dt() {
    for val in [f64::NAN, f64::INFINITY, -1.0, 0.0, 0.2] {
        assert!(policy().update(&voice(), val).is_err());
    }
    for f in [
        Features {
            speech_dbfs: f64::NAN,
            ..voice()
        },
        Features {
            speech_probability: -0.1,
            ..voice()
        },
    ] {
        assert!(policy().update(&f, 0.01).is_err());
    }
}

#[test]
fn invalid_configuration() {
    assert!(
        GainPolicy::new(Config {
            rise_db_per_s: -1.0,
            ..Config::default()
        })
        .is_err()
    );
    assert!(
        GainPolicy::new(Config {
            manual_hold_requires_rearm: false,
            ..Config::default()
        })
        .is_err()
    );
}

#[test]
fn negative_tracking_release_is_rejected() {
    assert!(
        GainPolicy::new(Config {
            track_release_s: -1.0,
            ..Config::default()
        })
        .is_err()
    );
}

#[test]
fn discontinuity_drops_release_keeps_manual_hold() {
    let mut p = policy();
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
    let mut p = policy();
    p.set_external_gain_bounds(-3.0, 2.0).unwrap();
    run(&mut p, &voice(), 2000);
    assert!(p.current_gain_db() <= 2.0);
    p.set_external_gain_bounds(-2.0, 1.0).unwrap();
    assert!(p.current_gain_db() <= 1.0);
}

/// A frame between syllables whose floor would cap the gain does not turn a
/// rise into a cut: the walk keeps the last trusted frame's request.
#[test]
fn gap_keeps_trusted_request() {
    // The default target asks +12 dB of the voice; its noise ceiling, -50
    // dBFS, would ask -10 dB of the gap's -40 dBFS floor.
    let mut policy = policy();
    run(&mut policy, &voice(), 100);
    let rising = policy.current_gain_db();
    assert!(rising > 0.0, "{rising}");
    let gap = Features {
        noise_dbfs: -40.0,
        speech_probability: 0.3,
        ..voice()
    };
    run(&mut policy, &gap, 5);
    assert!(
        policy.current_gain_db() >= rising,
        "{} < {rising}",
        policy.current_gain_db()
    );
}

/// A noise ceiling set during a pause bounds the walk at once: the levels
/// of the last voice are judged again under it, rather than its old request.
#[test]
fn new_ceiling_bounds_the_pause() {
    let mut policy = GainPolicy::new(Config {
        noise_ceiling_dbfs: None,
        ..Config::default()
    })
    .unwrap();
    run(&mut policy, &voice(), 100);
    let before = policy.current_gain_db();
    assert!(before > 0.0, "{before}");
    // The voice's -70 dBFS floor may rise no further than -70 + `before`.
    policy.set_noise_ceiling_dbfs(Some(-70.0 + before));
    let gap = Features {
        speech_probability: 0.3,
        ..voice()
    };
    run(&mut policy, &gap, 100);
    assert!(
        policy.current_gain_db() <= before + 1e-9,
        "{} > {before}",
        policy.current_gain_db()
    );
}

/// A trusted frame that peak safety cuts still sets the level the gaps after
/// it walk toward: a loud word must not leave the cached quiet one asking for
/// more gain.
#[test]
fn peak_cut_frame_refreshes_trusted_level() {
    let mut policy = GainPolicy::new(Config {
        noise_ceiling_dbfs: None,
        ..Config::default()
    })
    .unwrap();
    run(&mut policy, &voice(), 100);
    let loud = Features {
        speech_dbfs: -10.0,
        ..voice()
    };
    let cut = policy
        .update_with_peak_guard(&loud, 0.01, -1.0, -3.0)
        .unwrap();
    assert_eq!(cut.state, "peak_safety");
    let after_cut = policy.current_gain_db();
    let gap = Features {
        speech_probability: 0.3,
        ..loud
    };
    run(&mut policy, &gap, 20);
    assert!(
        policy.current_gain_db() <= after_cut,
        "{} > {after_cut}",
        policy.current_gain_db()
    );
}
