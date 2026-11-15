//! The controls of BigSound's filter graphs: their public names and the
//! internal LADSPA controls each sets, defaults, ranges, the depth alias,
//! and the values a device's graph takes.
use anyhow::{bail, Result};
use big_bass::control::{hrtf, Control};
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
    (HRTF_AMOUNT, &HRTF_GAINS, hrtf::AMOUNT),
    // The angle chooses the impulse responses a graph loads, not a graph
    // control (see `head_model::graph_id`).
    (AZIMUTH, &[], hrtf::AZIMUTH),
    (ELEVATION, &[], hrtf::ELEVATION),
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
/// mixers pass, the voicing of the HRTF path.
pub const HRTF_MODE: &str = "bighrtf:mode";
/// The range of [`HRTF_MODE`]; the BigSound profile plays intense.
const HRTF: Control = Control::new(0.0, 2.0, 2.0);
/// How much of the HRTF path plays against the dry one while a voicing
/// is on (see [`hrtf::blend_gains`]).
pub const HRTF_AMOUNT: &str = "bighrtf:amount";
/// The angle of the virtual speakers, snapped to the grid of [`hrtf`].
pub const AZIMUTH: &str = "bighrtf:azimuth";
pub const ELEVATION: &str = "bighrtf:elevation";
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
/// Gains of each mixer's inputs at HRTF `mode` and `amount`: the dry path
/// (delayed to the sets' alignment), natural from the left and right
/// speaker, intense from the left and right speaker.
pub fn hrtf_gains(mode: f64, amount: f64) -> [f64; 5] {
    let voicing = if mode == 1.0 {
        &hrtf::NATURAL
    } else {
        &hrtf::INTENSE
    };
    let (dry, wet) = hrtf::blend_gains(voicing, amount);
    if mode == 1.0 {
        [dry, wet, wet, 0.0, 0.0]
    } else if mode == 2.0 {
        [dry, 0.0, 0.0, wet, wet]
    } else {
        [1.0, 0.0, 0.0, 0.0, 0.0]
    }
}

/// The internal control values that set `public` to its value in
/// `controls`, validated and complete: the HRTF gains follow the mode and
/// the amount together.
pub fn internal_values(public: &str, controls: &HashMap<String, f64>) -> Vec<(&'static str, f64)> {
    let internals = resolve_internal(public).unwrap_or_default();
    if public == HRTF_MODE || public == HRTF_AMOUNT {
        let gains = hrtf_gains(controls[HRTF_MODE], controls[HRTF_AMOUNT]);
        internals
            .iter()
            .zip(gains.iter().cycle())
            .map(|(&internal, &gain)| (internal, gain))
            .collect()
    } else {
        internals
            .iter()
            .map(|&internal| (internal, controls[public]))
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

/// The controls that set the depth to `value` over `controls`, or `None`
/// outside 0..=3. The value rounds to a whole depth, as the HRTF mode does.
/// Natural and Intensa are presets of the HRTF stage: their voicing with
/// the speakers at [`hrtf::NATURAL_AZIMUTH`] or [`hrtf::INTENSE_AZIMUTH`],
/// the elevation kept, and the default amount when the amount was 0.
pub fn depth_controls(value: f64, controls: &HashMap<String, f64>) -> Option<HashMap<String, f64>> {
    let depth = value.round();
    if !(0.0..=3.0).contains(&depth) {
        return None;
    }
    let mode = (depth - 1.0).max(0.0);
    let mut set = HashMap::from([
        ("bigcross:amount".to_string(), 0.0),
        (HRTF_MODE.to_string(), mode),
    ]);
    if depth == 1.0 {
        set.extend(SUAVE.iter().map(|&(name, value)| (name.to_string(), value)));
    }
    if mode > 0.0 {
        let azimuth = if mode == 1.0 {
            hrtf::NATURAL_AZIMUTH
        } else {
            hrtf::INTENSE_AZIMUTH
        };
        set.insert(AZIMUTH.to_string(), azimuth);
        if controls[HRTF_AMOUNT] == 0.0 {
            set.insert(HRTF_AMOUNT.to_string(), hrtf::AMOUNT.default);
        }
    }
    Some(set)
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
/// mode rounds to a whole mode; the azimuth and the elevation snap to the
/// nearest angle of the grid.
pub fn control_value(name: &str, value: f64) -> Option<f64> {
    // Adding 0.0 turns a rounded -0.0 into 0.0.
    let value = if name == HRTF_MODE {
        value.round() + 0.0
    } else {
        value
    };
    if !value.is_finite()
        || !parameter_range(name).is_some_and(|(low, high)| (low..=high).contains(&value))
    {
        return None;
    }
    Some(match name {
        AZIMUTH => hrtf::snap(&hrtf::AZIMUTHS, value),
        ELEVATION => hrtf::snap(&hrtf::ELEVATIONS, value),
        _ => value,
    })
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

/// The internal control values of every control in `controls`, which is
/// complete (see [`with_defaults`]).
pub fn all_values(controls: &HashMap<String, f64>) -> Vec<(&'static str, f64)> {
    let mut values = Vec::new();
    for (public, _, _) in PARAMS {
        // The mode's entry sets the gains both share.
        if *public != HRTF_AMOUNT {
            values.extend(internal_values(public, controls));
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
/// sorted. A gain of the HRTF mixers names both the mode and the amount,
/// which set it together.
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
        .flat_map(|&(name, _)| {
            PARAMS
                .iter()
                .filter(move |(_, internals, _)| internals.contains(&name))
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

    /// The depth alias, from the specification: Desligado and Suave set
    /// the crossfeed and turn the HRTF stage off; Natural and Intensa set
    /// their voicing at 30° and 47°, keep the elevation, and bring the
    /// amount to its default only from 0.
    #[test]
    fn depth_presets_set_voicing_and_angle() {
        let mut from = with_defaults(&HashMap::new());
        from.insert(AZIMUTH.into(), 60.0);
        from.insert(ELEVATION.into(), 15.0);
        let (off, half, default) = (0.0, 0.75, Some(hrtf::AMOUNT.default));
        // (depth, amount before, mode, crossfeed, azimuth, amount set)
        let table = [
            (0.0, off, 0.0, 0.0, None, None),
            (1.0, off, 0.0, 0.4, None, None),
            (2.0, off, 1.0, 0.0, Some(30.0), default),
            (2.0, half, 1.0, 0.0, Some(30.0), None),
            (3.0, off, 2.0, 0.0, Some(47.0), default),
            (3.0, half, 2.0, 0.0, Some(47.0), None),
        ];
        for (value, amount, mode, crossfeed, azimuth, amount_set) in table {
            from.insert(HRTF_AMOUNT.into(), amount);
            let set = depth_controls(value, &from).unwrap();
            let row = format!("depth {value} from amount {amount}");
            assert_eq!(set[HRTF_MODE], mode, "{row}");
            assert_eq!(set["bigcross:amount"], crossfeed, "{row}");
            assert_eq!(set.get(AZIMUTH).copied(), azimuth, "{row}");
            assert_eq!(set.get(HRTF_AMOUNT).copied(), amount_set, "{row}");
            assert!(!set.contains_key(ELEVATION), "{row}");
            let mut after = from.clone();
            after.extend(set);
            assert_eq!(depth(&after), value, "{row}");
        }
        let suave = depth_controls(1.0, &from).unwrap();
        assert_eq!(
            (suave["bigcross:cutoff_hz"], suave["bigcross:delay_us"]),
            (720.0, 69.0)
        );
        assert_eq!(depth_controls(2.6, &from).unwrap()[HRTF_MODE], 2.0);
        for value in [f64::NAN, f64::INFINITY, -0.6, 3.5] {
            assert!(depth_controls(value, &from).is_none(), "{value}");
        }
    }

    /// The grid of the specification: azimuth 15 to 45 and 50 to 90 in
    /// steps of 5, and 47; the elevations SADIE II measures in -20..40. A
    /// value halfway between two points takes the lower one.
    #[test]
    fn angles_snap_to_the_grid() {
        let table = [
            (AZIMUTH, 15.0, Some(15.0)),
            (AZIMUTH, 17.5, Some(15.0)),
            (AZIMUTH, 17.6, Some(20.0)),
            (AZIMUTH, 33.0, Some(35.0)),
            (AZIMUTH, 46.0, Some(45.0)),
            (AZIMUTH, 46.1, Some(47.0)),
            (AZIMUTH, 48.5, Some(47.0)),
            (AZIMUTH, 48.6, Some(50.0)),
            (AZIMUTH, 88.0, Some(90.0)),
            (AZIMUTH, 90.0, Some(90.0)),
            (AZIMUTH, 14.9, None),
            (AZIMUTH, 90.1, None),
            (AZIMUTH, f64::NAN, None),
            (ELEVATION, -15.0, Some(-15.0)),
            (ELEVATION, -7.5, Some(-15.0)),
            (ELEVATION, -7.4, Some(0.0)),
            (ELEVATION, 5.0, Some(0.0)),
            (ELEVATION, 22.5, Some(15.0)),
            (ELEVATION, 30.0, Some(30.0)),
            (ELEVATION, -15.1, None),
            (ELEVATION, 30.1, None),
            (ELEVATION, f64::INFINITY, None),
        ];
        for (name, value, snapped) in table {
            assert_eq!(control_value(name, value), snapped, "{name} {value}");
        }
        assert_eq!(control_value(HRTF_AMOUNT, 0.3), Some(0.3));
        assert_eq!(control_value(HRTF_AMOUNT, 1.1), None);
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
        // The whole HRTF path, as every graph played before the amount.
        let mut controls = with_defaults(&HashMap::new());
        controls.insert(HRTF_AMOUNT.into(), 1.0);
        for (mode, playing) in [(0.0, "1"), (1.0, "23"), (2.0, "45")] {
            controls.insert(HRTF_MODE.into(), mode);
            let gains = internal_values(HRTF_AMOUNT, &controls);
            assert_eq!(gains, internal_values(HRTF_MODE, &controls));
            assert_eq!(gains.len(), 10);
            for (internal, gain) in gains {
                let input = internal.chars().last().unwrap();
                let wanted = if playing.contains(input) { 1.0 } else { 0.0 };
                assert_eq!(gain, wanted, "mode {mode} {internal}");
            }
        }
        // No HRTF path: the dry one alone, whatever the voicing.
        controls.insert(HRTF_AMOUNT.into(), 0.0);
        assert_eq!(hrtf_gains(1.0, 0.0), [1.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(hrtf_gains(2.0, 0.0), [1.0, 0.0, 0.0, 0.0, 0.0]);
        controls.insert("bigeq:low".into(), -12.0);
        assert_eq!(
            internal_values("bigeq:low", &controls),
            [("bigeq:low", -12.0)]
        );
        assert!(internal_values(AZIMUTH, &controls).is_empty());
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

    /// The `<node>:<control>` values of the `control` blocks in section
    /// `section` of the WirePlumber configuration, sorted.
    fn configured_controls(config: &str, section: &str) -> Vec<(String, f64)> {
        let start = config
            .find(&format!("\n{section} = {{"))
            .unwrap_or_else(|| panic!("no section {section}"));
        let body = &config[start + 1..];
        let body = &body[..body.find("\n}").unwrap()];
        let mut graph = Vec::new();
        let (mut node, mut in_control) = ("", false);
        for line in body.lines().map(str::trim) {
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
        graph
    }

    /// The limiter graph of Som original on Bluetooth holds what BigLoud
    /// holds on a Bluetooth output with the compressor off: the limiter on
    /// at [`BLUETOOTH_CEILING_DB`], the rest at the defaults.
    #[test]
    fn limiter_graph_holds_bluetooth_ceiling() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../configs/wireplumber/80-bigsound.conf.in"
        );
        let config = std::fs::read_to_string(path).unwrap();
        let compressor_off = with_defaults(&HashMap::from([("bigloud:amount".into(), 0.0)]));
        let mut wanted: Vec<(String, f64)> = device_values(all_values(&compressor_off), true)
            .into_iter()
            .filter(|(internal, _)| internal.starts_with("bigloud:"))
            .map(|(internal, value)| (internal.to_string(), value))
            .collect();
        wanted.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            configured_controls(&config, "bigsound.limiter-graph"),
            wanted
        );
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
        let graph = configured_controls(&config, "bigsound.filter-graph");
        let mut wanted: Vec<(String, f64)> = all_values(&with_defaults(&HashMap::new()))
            .into_iter()
            .map(|(internal, value)| (internal.to_string(), value))
            .collect();
        // The dry paths' delay, which the daemon never sets: DRY_DELAY
        // samples at 48 kHz and half a sample, as PipeWire truncates it to
        // whole samples at the graph rate.
        let dry_delay = (hrtf::DRY_DELAY as f64 + 0.5) / 48000.0;
        for node in ["hrtf_dry_l", "hrtf_dry_r"] {
            wanted.push((format!("{node}:Delay (s)"), dry_delay));
        }
        wanted.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(graph, wanted);
        // processing.lua loads the files of the grid's angles, and names
        // the graph above with the default angle.
        let numbers = |key: &str| -> Vec<f64> {
            let line = config
                .lines()
                .map(str::trim)
                .find_map(|line| line.strip_prefix(key)?.trim().strip_prefix('='))
                .unwrap_or_else(|| panic!("{key} in bigsound.hrtf-angles"));
            line.trim()
                .trim_matches(['[', ']'])
                .split_whitespace()
                .map(|value| value.parse().unwrap())
                .collect()
        };
        assert_eq!(numbers("azimuths"), hrtf::AZIMUTHS);
        assert_eq!(numbers("elevations"), hrtf::ELEVATIONS);
        assert_eq!(numbers("azimuth "), [hrtf::AZIMUTH.default]);
        assert_eq!(numbers("elevation "), [hrtf::ELEVATION.default]);
        let template = format!(
            "sadie-d1-az{}-el{}-",
            hrtf::AZIMUTH.default,
            hrtf::ELEVATION.default
        );
        assert_eq!(config.matches(&template).count(), 8);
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
        let differing = ["bigbass:mix", "bighrtf:amount", "bighrtf:mode"];
        assert_eq!(differing_controls(&live, &wanted), differing);
        live.remove("bigbass_r:mix");
        assert!(needs_push(Some(&live), &wanted));
        assert_eq!(differing_controls(&live, &wanted), differing);
    }
}
