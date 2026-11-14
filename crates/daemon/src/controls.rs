//! The controls of BigSound's filter graphs: their public names and the
//! internal LADSPA controls each sets, defaults, ranges, the depth alias,
//! and the values a device's graph takes.
use anyhow::{bail, Result};
use big_bass::control::Control;
use std::collections::HashMap;

/// Public alias → (internal LADSPA control IDs, range and default).
///
/// Each module crate owns the range and default of its controls; the
/// defaults are the **BigSound** profile's, the values of
/// `crates/daemon/data/profiles/00-default.json` and of the graph in
/// `configs/wireplumber/80-bigsound.conf.in`, which every graph starts from.
pub const PARAMS: &[(&str, &[&str], Control)] = &[
    (
        "bigbass:target_freq",
        &["bigbass_l:target_freq", "bigbass_r:target_freq"],
        big_bass::TARGET_FREQ,
    ),
    (
        "bigbass:drive",
        &["bigbass_l:drive", "bigbass_r:drive"],
        big_bass::DRIVE,
    ),
    (
        "bigbass:mix",
        &["bigbass_l:mix", "bigbass_r:mix"],
        big_bass::MIX,
    ),
    (
        "bigbass:cut_dry_lows",
        &["bigbass_l:cut_dry_lows", "bigbass_r:cut_dry_lows"],
        big_bass::CUT_DRY_LOWS,
    ),
    (
        "bigbass:loudness_db",
        &["bigbass_l:loudness_db", "bigbass_r:loudness_db"],
        big_bass::LOUDNESS_DB,
    ),
    (
        "bigclarity:target_freq",
        &["bigclarity_l:target_freq", "bigclarity_r:target_freq"],
        big_clarity::TARGET_FREQ,
    ),
    (
        "bigclarity:drive",
        &["bigclarity_l:drive", "bigclarity_r:drive"],
        big_clarity::DRIVE,
    ),
    (
        "bigclarity:mix",
        &["bigclarity_l:mix", "bigclarity_r:mix"],
        big_clarity::MIX,
    ),
    ("bigspace:width", &["bigspace:width"], big_space::WIDTH),
    (
        "bigspace:bass_keep_hz",
        &["bigspace:bass_keep_hz"],
        big_space::BASS_KEEP_HZ,
    ),
    ("bigspace:mix", &["bigspace:mix"], big_space::MIX),
    ("bigcross:amount", &["bigcross:amount"], big_cross::AMOUNT),
    (
        "bigcross:cutoff_hz",
        &["bigcross:cutoff_hz"],
        big_cross::CUTOFF_HZ,
    ),
    (
        "bigcross:delay_us",
        &["bigcross:delay_us"],
        big_cross::DELAY_US,
    ),
    (HRTF_MODE, &HRTF_GAINS, HRTF),
    ("bigeq:low", &["bigeq:low"], big_eq::GAIN_DB),
    ("bigeq:300", &["bigeq:300"], big_eq::GAIN_DB),
    ("bigeq:1k", &["bigeq:1k"], big_eq::GAIN_DB),
    ("bigeq:3k", &["bigeq:3k"], big_eq::GAIN_DB),
    ("bigeq:6k", &["bigeq:6k"], big_eq::GAIN_DB),
    ("bigeq:high", &["bigeq:high"], big_eq::GAIN_DB),
    ("bigloud:amount", &["bigloud:amount"], big_loud::AMOUNT),
    (
        "bigloud:ceiling_db",
        &["bigloud:ceiling_db"],
        big_loud::CEILING_DB,
    ),
    ("bigloud:mix", &["bigloud:mix"], big_loud::MIX),
    (
        "bigloud:release_ms",
        &["bigloud:release_ms"],
        big_loud::RELEASE_MS,
    ),
    (LIMITER, &[LIMITER], big_loud::LIMITER),
];

/// The limiter release every graph played before it was a control: state
/// saved before then keeps it.
pub const FIXED_RELEASE: (&str, f64) = ("bigloud:release_ms", 50.0);

/// 0 off, 1 natural, 2 intense: which inputs the `hrtf_l` and `hrtf_r`
/// mixers pass.
pub const HRTF_MODE: &str = "bighrtf:mode";
/// The range of [`HRTF_MODE`]; the BigSound profile plays intense.
const HRTF: Control = Control::new(0.0, 2.0, 2.0);
pub const LIMITER: &str = "bigloud:limiter";
pub const HRTF_GAINS: [&str; 10] = [
    "hrtf_l:Gain 1",
    "hrtf_l:Gain 2",
    "hrtf_l:Gain 3",
    "hrtf_l:Gain 4",
    "hrtf_l:Gain 5",
    "hrtf_r:Gain 1",
    "hrtf_r:Gain 2",
    "hrtf_r:Gain 3",
    "hrtf_r:Gain 4",
    "hrtf_r:Gain 5",
];
/// Gains of each mixer's inputs per mode: dry, natural from the left and
/// right speaker, intense from the left and right speaker.
pub const MODE_GAINS: [[f64; 5]; 3] = [
    [1.0, 0.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0, 1.0],
];

/// The internal control values that set `public` to a validated `value`.
pub fn internal_values(public: &str, value: f64) -> Vec<(&'static str, f64)> {
    let internals = resolve_internal(public).unwrap_or_default();
    if public == HRTF_MODE {
        let gains = MODE_GAINS[value as usize];
        internals
            .iter()
            .zip(gains.iter().cycle())
            .map(|(&internal, &gain)| (internal, gain))
            .collect()
    } else {
        internals
            .iter()
            .map(|&internal| (internal, value))
            .collect()
    }
}

pub fn resolve_internal(name: &str) -> Option<&'static [&'static str]> {
    PARAMS
        .iter()
        .find(|(public, _, _)| *public == name)
        .map(|(_, internals, _)| *internals)
}

/// Public alias over the crossfeed and the HRTF mode: 0 off, 1 Suave
/// (crossfeed), 2 Natural, 3 Intensa (HRTF modes 1 and 2). Profiles hold
/// the controls it sets, never the alias.
pub const DEPTH: &str = "depth";

/// Suave's crossfeed amount, cutoff and delay.
pub const SUAVE: [(&str, f64); 3] = [
    ("bigcross:amount", 0.4),
    ("bigcross:cutoff_hz", 720.0),
    ("bigcross:delay_us", 69.0),
];

/// The controls that set the depth to `value`, or `None` outside 0..=3. The
/// value rounds to a whole depth, as the HRTF mode does.
pub fn depth_controls(value: f64) -> Option<HashMap<String, f64>> {
    let depth = value.round();
    if !(0.0..=3.0).contains(&depth) {
        return None;
    }
    let mut controls = HashMap::from([
        ("bigcross:amount".to_string(), 0.0),
        (HRTF_MODE.to_string(), (depth - 1.0).max(0.0)),
    ]);
    if depth == 1.0 {
        controls.extend(SUAVE.iter().map(|&(name, value)| (name.to_string(), value)));
    }
    Some(controls)
}

/// The depth `controls` play: an HRTF mode, else Suave while the crossfeed
/// runs.
pub fn depth(controls: &HashMap<String, f64>) -> f64 {
    match controls[HRTF_MODE] {
        mode if mode > 0.0 => mode + 1.0,
        _ if controls["bigcross:amount"] > 0.0 => 1.0,
        _ => 0.0,
    }
}

/// The range of control `name`, its module's.
pub fn parameter_range(name: &str) -> Option<(f64, f64)> {
    PARAMS
        .iter()
        .find(|(public, _, _)| *public == name)
        .map(|(_, _, control)| (control.min, control.max))
}

/// The value a control takes, or `None` outside its finite range. The HRTF
/// mode rounds to a whole mode.
pub fn control_value(name: &str, value: f64) -> Option<f64> {
    // Adding 0.0 turns a rounded -0.0 into 0.0.
    let value = if name == HRTF_MODE {
        value.round() + 0.0
    } else {
        value
    };
    (value.is_finite()
        && parameter_range(name).is_some_and(|(low, high)| (low..=high).contains(&value)))
    .then_some(value)
}

/// Bluetooth codecs clip a full-scale signal: SBC and aptX above 0 and
/// -0.5 dBTP, AAC above -1.5 dBTP.
pub const BLUETOOTH_CEILING_DB: f64 = -1.5;

/// The internal `values` a device's graph takes: on Bluetooth the limiter
/// stays on and its ceiling at most at [`BLUETOOTH_CEILING_DB`].
pub fn device_values(
    mut values: Vec<(&'static str, f64)>,
    bluetooth: bool,
) -> Vec<(&'static str, f64)> {
    if bluetooth {
        for (name, value) in &mut values {
            match *name {
                "bigloud:ceiling_db" => *value = value.min(BLUETOOTH_CEILING_DB),
                LIMITER => *value = 1.0,
                _ => {}
            }
        }
    }
    values
}

/// One PipeWire update for the complete control transaction.
pub fn control_pod(values: &[(&str, f64)]) -> Result<String> {
    use std::fmt::Write;
    let mut pod = String::from("{ params = [ ");
    for &(internal, value) in values {
        if !value.is_finite() || !PARAMS.iter().any(|(_, names, _)| names.contains(&internal)) {
            bail!("invalid internal control or non-finite value");
        }
        write!(&mut pod, "\"{internal}\" {value} ")?;
    }
    pod.push_str("] }");
    Ok(pod)
}

/// The internal control values of every control in `controls`.
pub fn all_values(controls: &HashMap<String, f64>) -> Vec<(&'static str, f64)> {
    let mut values = Vec::new();
    for (public, _, _) in PARAMS {
        if let Some(&value) = controls.get(*public) {
            values.extend(internal_values(public, value));
        }
    }
    values
}

/// Whether a graph reporting `live` controls needs `wanted`: it reports
/// none yet, or one differs (see [`differing_controls`]).
pub fn needs_push(live: Option<&HashMap<String, f64>>, wanted: &[(&str, f64)]) -> bool {
    live.is_none_or(|live| !differing_controls(live, wanted).is_empty())
}

/// The public controls whose internal values in `wanted` a graph reporting
/// `live` lacks or holds otherwise, beyond the f32 the plugins store;
/// sorted.
pub fn differing_controls(
    live: &HashMap<String, f64>,
    wanted: &[(&str, f64)],
) -> Vec<&'static str> {
    let mut differing: Vec<&'static str> = wanted
        .iter()
        .filter(|&&(name, value)| {
            live.get(name)
                .is_none_or(|live| (live - value).abs() > 1e-5 * value.abs().max(1.0))
        })
        .filter_map(|&(name, _)| {
            PARAMS
                .iter()
                .find(|(_, internals, _)| internals.contains(&name))
                .map(|&(public, _, _)| public)
        })
        .collect();
    differing.sort_unstable();
    differing.dedup();
    differing
}

/// The controls every graph starts from, with `params` over them.
pub fn with_defaults(params: &HashMap<String, f64>) -> HashMap<String, f64> {
    let mut controls: HashMap<String, f64> = PARAMS
        .iter()
        .map(|(name, _, control)| (name.to_string(), control.default))
        .collect();
    controls.extend(params.iter().map(|(name, value)| (name.clone(), *value)));
    controls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_maps_to_crossfeed_and_hrtf() {
        let mut controls = with_defaults(&HashMap::new());
        assert_eq!(depth(&controls), 3.0);
        for (value, mode, amount) in [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.4),
            (2.0, 1.0, 0.0),
            (3.0, 2.0, 0.0),
        ] {
            let set = depth_controls(value).unwrap();
            assert_eq!(set[HRTF_MODE], mode, "{value}");
            assert_eq!(set["bigcross:amount"], amount, "{value}");
            controls.extend(set);
            assert_eq!(depth(&controls), value);
        }
        let suave = depth_controls(1.0).unwrap();
        assert_eq!(
            (suave["bigcross:cutoff_hz"], suave["bigcross:delay_us"]),
            (720.0, 69.0)
        );
        assert_eq!(depth_controls(2.6).unwrap()[HRTF_MODE], 2.0);
        for value in [f64::NAN, f64::INFINITY, -0.6, 3.5] {
            assert!(depth_controls(value).is_none(), "{value}");
        }
    }

    #[test]
    fn invalid_controls_are_rejected() {
        for value in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert_eq!(control_value("bigloud:amount", value), None);
        }
        assert_eq!(control_value("unknown", 0.5), None);
    }

    #[test]
    fn hrtf_mode_rounds_to_mixer_gains() {
        assert_eq!(control_value(HRTF_MODE, 1.4), Some(1.0));
        assert_eq!(control_value(HRTF_MODE, 2.6), None);
        assert!(control_value(HRTF_MODE, -0.4).unwrap().is_sign_positive());
        let intense = internal_values(HRTF_MODE, 2.0);
        assert_eq!(intense.len(), 10);
        for (internal, gain) in intense {
            let input = internal.chars().last().unwrap();
            assert_eq!(
                gain,
                if "45".contains(input) { 1.0 } else { 0.0 },
                "{internal}"
            );
        }
        assert_eq!(internal_values("bigeq:low", -12.0), [("bigeq:low", -12.0)]);
        assert_eq!(control_value("bigeq:6k", 12.5), None);
    }

    #[test]
    fn bluetooth_keeps_its_limiter_under_the_cap() {
        let wanted = vec![
            ("bigloud:ceiling_db", 0.0),
            ("bigloud:limiter", 0.0),
            ("bigloud:amount", 0.5),
        ];
        assert_eq!(device_values(wanted.clone(), false), wanted);
        assert_eq!(
            device_values(wanted, true),
            [
                ("bigloud:ceiling_db", -1.5),
                ("bigloud:limiter", 1.0),
                ("bigloud:amount", 0.5)
            ]
        );
        let lower = vec![("bigloud:ceiling_db", -3.0)];
        assert_eq!(device_values(lower.clone(), true), lower);
    }

    #[test]
    fn control_pod_refuses_injection() {
        let pod = control_pod(&[("bigbass_l:mix", 0.2), ("bigbass_r:mix", 0.2)]).unwrap();
        assert_eq!(
            pod,
            "{ params = [ \"bigbass_l:mix\" 0.2 \"bigbass_r:mix\" 0.2 ] }"
        );
        assert!(control_pod(&[("bad\" ] }", 0.2)]).is_err());
        assert!(control_pod(&[("bigbass_l:mix", f64::INFINITY)]).is_err());
    }

    /// The graph WirePlumber loads starts every control where the daemon
    /// would set it from the defaults: the values in its `control` blocks
    /// are the BigSound profile's, as the modules own them.
    #[test]
    fn graph_config_starts_at_defaults() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../configs/wireplumber/80-bigsound.conf.in"
        );
        let config = std::fs::read_to_string(path).unwrap();
        let mut graph = Vec::new();
        let (mut node, mut in_control) = ("", false);
        for line in config.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix("name") {
                node = name.trim_start().trim_start_matches('=').trim();
            } else if line.starts_with("control") {
                in_control = true;
            } else if line == "}" {
                in_control = false;
            } else if in_control {
                let (control, value) = line.split_once('=').unwrap();
                let control = control.trim().trim_matches('"');
                graph.push((format!("{node}:{control}"), value.trim().parse().unwrap()));
            }
        }
        graph.sort_by(|a, b| a.0.cmp(&b.0));
        let mut wanted: Vec<(String, f64)> = all_values(&with_defaults(&HashMap::new()))
            .into_iter()
            .map(|(internal, value)| (internal.to_string(), value))
            .collect();
        wanted.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(graph, wanted);
    }

    #[test]
    fn graph_needs_push_until_it_matches() {
        let wanted = all_values(&with_defaults(&HashMap::new()));
        assert_eq!(wanted.len(), 43);
        assert!(needs_push(None, &wanted));
        let mut live: HashMap<String, f64> = wanted
            .iter()
            .map(|(name, value)| (name.to_string(), f64::from(*value as f32)))
            .collect();
        assert!(!needs_push(Some(&live), &wanted));
        assert!(differing_controls(&live, &wanted).is_empty());
        // One channel of a stereo control, one gain of the HRTF mode.
        live.insert("bigbass_r:mix".into(), 0.4);
        live.insert("hrtf_l:Gain 3".into(), 1.0);
        assert!(needs_push(Some(&live), &wanted));
        let differing = ["bigbass:mix", "bighrtf:mode"];
        assert_eq!(differing_controls(&live, &wanted), differing);
        live.remove("bigbass_r:mix");
        assert!(needs_push(Some(&live), &wanted));
        assert_eq!(differing_controls(&live, &wanted), differing);
    }
}
