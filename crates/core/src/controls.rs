//! The controls of BigSound's filter graphs: their public names and the
//! internal LADSPA controls each sets, defaults, ranges, the depth alias,
//! and the values a device's graph takes.
use crate::correction::Channel;
use crate::heads::VOICINGS;
use big_bass::control::{Control, hrtf};
use std::collections::HashMap;

/// Public alias → (internal LADSPA control IDs, range and default).
///
/// Each module crate owns the range and default of its controls; the
/// defaults are the **BigSound** profile's, the values of
/// `crates/core/data/profiles/00-default.json` and of the graph in
/// `configs/wireplumber/80-bigsound.conf.in`, which every graph starts from.
pub const PARAMS: &[(&str, &[&str], Control)] = &[
    (
        "bigbass:target_freq",
        &["bigbass:target_freq"],
        big_bass::TARGET_FREQ,
    ),
    ("bigbass:drive", &["bigbass:drive"], big_bass::DRIVE),
    ("bigbass:mix", &["bigbass:mix"], big_bass::MIX),
    (CUT_DRY_LOWS, &[CUT_DRY_LOWS], big_bass::CUT_DRY_LOWS),
    (
        "bigbass:loudness_db",
        &["bigbass:loudness_db"],
        big_bass::LOUDNESS_DB,
    ),
    (
        "bigclarity:target_freq",
        &["bigclarity:target_freq"],
        big_clarity::TARGET_FREQ,
    ),
    (
        "bigclarity:drive",
        &["bigclarity:drive"],
        big_clarity::DRIVE,
    ),
    ("bigclarity:mix", &["bigclarity:mix"], big_clarity::MIX),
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
    // control (see `reconcile::device_entry`).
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
pub(crate) const FIXED_RELEASE: (&str, f64) = ("bigloud:release_ms", 50.0);

/// 0 off, 1 natural, 2 intense, 3 separated: the voicing of the HRTF path,
/// whose set the graph loads (see [`hrtf_voicing`]).
pub(crate) const HRTF_MODE: &str = "bighrtf:mode";
/// The range of [`HRTF_MODE`]; the BigSound profile plays separated, the
/// Natural depth.
const HRTF: Control = Control::new(0.0, 3.0, 3.0);
/// How much of the HRTF path plays against the dry one while a voicing
/// is on (see [`hrtf::blend_gains`]).
pub(crate) const HRTF_AMOUNT: &str = "bighrtf:amount";
/// The angle of the virtual speakers, snapped to the grid of [`hrtf`].
pub(crate) const AZIMUTH: &str = "bighrtf:azimuth";
pub(crate) const ELEVATION: &str = "bighrtf:elevation";
/// Whether BigLoud's limiter is on: 1 on, 0 off.
pub const LIMITER: &str = "bigloud:limiter";
/// Whether BigBass cuts the lows of the dry signal: 1 on, 0 off.
pub(crate) const CUT_DRY_LOWS: &str = "bigbass:cut_dry_lows";
pub(crate) const HRTF_GAINS: [&str; 6] = [
    "hrtf_l:Gain 1",
    "hrtf_l:Gain 2",
    "hrtf_l:Gain 3",
    "hrtf_r:Gain 1",
    "hrtf_r:Gain 2",
    "hrtf_r:Gain 3",
];

/// The set HRTF `mode` plays, a name of [`crate::heads::VOICINGS`], and its
/// blend constants; `None` when the mode plays none.
pub(crate) fn hrtf_voicing(mode: f64) -> Option<(&'static str, &'static hrtf::Voicing)> {
    match mode {
        1.0 => Some((VOICINGS[0], &hrtf::NATURAL)),
        2.0 => Some((VOICINGS[1], &hrtf::INTENSE)),
        3.0 => Some((VOICINGS[2], &hrtf::SEPARATED)),
        _ => None,
    }
}

/// Gains of each mixer's inputs at HRTF `mode` and `amount`: the dry path
/// (delayed to the set's alignment), then the set from the left and right
/// speaker.
pub(crate) fn hrtf_gains(mode: f64, amount: f64) -> [f64; 3] {
    let Some((_, voicing)) = hrtf_voicing(mode) else {
        return [1.0, 0.0, 0.0];
    };
    let (dry, wet) = hrtf::blend_gains(voicing, amount);
    [dry, wet, wet]
}

/// The internal control values that set `public` to its value in
/// `controls`, validated and complete: the HRTF gains follow the mode and
/// the amount together.
pub(crate) fn internal_values(
    public: &str,
    controls: &HashMap<String, f64>,
) -> Vec<(&'static str, f64)> {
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

/// The internal LADSPA controls public control `name` sets; `None` for a
/// name that is no control.
pub fn resolve_internal(name: &str) -> Option<&'static [&'static str]> {
    PARAMS
        .iter()
        .find(|(public, _, _)| *public == name)
        .map(|(_, internals, _)| *internals)
}

/// Public alias over the HRTF mode: 0 Off, 1 Soft, 2 Natural, 3 Intense,
/// which play the natural, separated and intense voicings (see
/// [`DEPTH_MODES`]). Profiles hold the controls it sets, never the alias.
pub const DEPTH: &str = "depth";

/// The [`HRTF_MODE`] of each depth. The window names the separated voicing
/// Natural and the natural voicing Soft; the modes keep their numbers, which
/// saved profiles hold.
const DEPTH_MODES: [f64; 4] = [0.0, 1.0, 3.0, 2.0];

/// The crossfeed, which no depth plays: Soft played it before it played the
/// natural voicing.
const CROSSFEED: &str = "bigcross:amount";

/// The controls that set the depth to `value` over `controls`, or `None`
/// outside 0..=3. The value rounds to a whole depth, as the HRTF mode does.
/// Every depth turns the crossfeed off. Soft, Natural and Intense are
/// presets of the HRTF stage: their voicing with the speakers at
/// [`hrtf::NATURAL_AZIMUTH`] for Soft and [`hrtf::INTENSE_AZIMUTH`] for the
/// other two, the elevation kept, and the default amount when the amount
/// was 0.
pub fn depth_controls(value: f64, controls: &HashMap<String, f64>) -> Option<HashMap<String, f64>> {
    let rounded = value.round();
    if !(0.0..=3.0).contains(&rounded) {
        return None;
    }
    let mode = DEPTH_MODES[rounded as usize];
    let mut set = HashMap::from([(CROSSFEED.to_string(), 0.0), (HRTF_MODE.to_string(), mode)]);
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

/// The depth whose HRTF mode `controls` play. Crossfeed without an HRTF
/// mode, a Soft saved before, reads as Soft, so that Off still turns it off.
pub fn depth(controls: &HashMap<String, f64>) -> f64 {
    let mode = controls[HRTF_MODE];
    if mode == 0.0 && controls[CROSSFEED] > 0.0 {
        return 1.0;
    }
    DEPTH_MODES
        .iter()
        .position(|&depth_mode| depth_mode == mode)
        .map_or(0.0, |depth| depth as f64)
}

/// The range of control `name`, its module's.
pub(crate) fn parameter_range(name: &str) -> Option<(f64, f64)> {
    PARAMS
        .iter()
        .find(|(public, _, _)| *public == name)
        .map(|(_, _, control)| (control.min, control.max))
}

/// The value a control takes, or `None` outside its finite range. The HRTF
/// mode rounds to a whole mode; the azimuth and the elevation snap to the
/// nearest angle of the grid; a switch is 1 above 0.5, else 0, so the
/// plugin, which reads any value above 0 as on, plays what status says.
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
        LIMITER | CUT_DRY_LOWS if value > 0.5 => 1.0,
        LIMITER | CUT_DRY_LOWS => 0.0,
        _ => value,
    })
}

/// The internal control values of every control in `controls`, which is
/// complete (see [`with_defaults`]).
pub(crate) fn all_values(controls: &HashMap<String, f64>) -> Vec<(&'static str, f64)> {
    let mut values = Vec::new();
    for (public, _, _) in PARAMS {
        // The mode's entry sets the gains both share.
        if *public != HRTF_AMOUNT {
            values.extend(internal_values(public, controls));
        }
    }
    values
}

/// The two instances of the correction label, left and right channel (see
/// [`crate::correction`]).
pub const CORRECTION_NODES: [&str; 2] = ["correction_l", "correction_r"];

/// The internal controls of [`CORRECTION_NODES`] for `channels`. Flat, only
/// each preamp and band gain at 0 dB: the bands settle silent whatever
/// shape they hold.
pub(crate) fn correction_values(channels: Option<&[Channel; 2]>) -> Vec<(String, f64)> {
    use big_eq::correction::{BAND_PORTS, Band, PREAMP_PORT};
    let port = |node: &str, name: &std::ffi::CStr| {
        format!("{node}:{}", name.to_str().expect("ASCII port names"))
    };
    let mut values = Vec::new();
    for (side, node) in CORRECTION_NODES.iter().enumerate() {
        let channel = channels.map(|channels| &channels[side]);
        values.push((
            port(node, PREAMP_PORT),
            channel.map_or(0.0, |channel| channel.preamp_db),
        ));
        for (band, [kind, freq, q, gain]) in BAND_PORTS.iter().enumerate() {
            let Some(channel) = channel else {
                values.push((port(node, gain), 0.0));
                continue;
            };
            let off = Band::OFF;
            let (kind_value, freq_value, q_value, gain_value) = match channel.filters.get(band) {
                Some(filter) => (
                    filter.kind.control(),
                    filter.freq_hz,
                    filter.q,
                    filter.gain_db,
                ),
                None => (
                    off.kind.control(),
                    f64::from(off.freq_hz),
                    f64::from(off.q),
                    0.0,
                ),
            };
            values.push((port(node, kind), kind_value));
            values.push((port(node, freq), freq_value));
            values.push((port(node, q), q_value));
            values.push((port(node, gain), gain_value));
        }
    }
    values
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
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    /// The depth alias, from the specification: Off turns the HRTF stage
    /// off; Soft, Natural and Intense set the natural, separated and
    /// intense voicings at 30°, 47° and 47°, keep the elevation, and bring
    /// the amount to its default only from 0. Every depth turns the
    /// crossfeed off.
    #[test]
    fn depth_presets_set_voicing_and_angle() {
        let mut from = with_defaults(&HashMap::new());
        from.insert(AZIMUTH.into(), 60.0);
        from.insert(ELEVATION.into(), 15.0);
        from.insert("bigcross:amount".into(), 0.4);
        let (off, half, default) = (0.0, 0.75, Some(hrtf::AMOUNT.default));
        // (depth, amount before, mode, azimuth, amount set)
        let table = [
            (0.0, off, 0.0, None, None),
            (1.0, off, 1.0, Some(30.0), default),
            (1.0, half, 1.0, Some(30.0), None),
            (2.0, off, 3.0, Some(47.0), default),
            (2.0, half, 3.0, Some(47.0), None),
            (3.0, off, 2.0, Some(47.0), default),
            (3.0, half, 2.0, Some(47.0), None),
        ];
        for (value, amount, mode, azimuth, amount_set) in table {
            from.insert(HRTF_AMOUNT.into(), amount);
            let set = depth_controls(value, &from).unwrap();
            let row = format!("depth {value} from amount {amount}");
            assert_eq!(set[HRTF_MODE], mode, "{row}");
            assert_eq!(set["bigcross:amount"], 0.0, "{row}");
            assert_eq!(set.get(AZIMUTH).copied(), azimuth, "{row}");
            assert_eq!(set.get(HRTF_AMOUNT).copied(), amount_set, "{row}");
            assert!(!set.contains_key(ELEVATION), "{row}");
            let mut after = from.clone();
            after.extend(set);
            assert_eq!(depth(&after), value, "{row}");
        }
        assert_eq!(depth_controls(2.6, &from).unwrap()[HRTF_MODE], 2.0);
        // The crossfeed Soft played before: Soft until Off turns it off.
        let mut crossfeed = from.clone();
        crossfeed.insert(HRTF_MODE.into(), 0.0);
        assert_eq!(depth(&crossfeed), 1.0);
        crossfeed.extend(depth_controls(0.0, &crossfeed).unwrap());
        assert_eq!(depth(&crossfeed), 0.0);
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

    /// A switch saved between 0 and 1 plays as status reads it: on above
    /// 0.5, where the plugin alone would read on above 0.
    #[test]
    fn switches_are_whole() {
        for name in [LIMITER, CUT_DRY_LOWS] {
            for (value, played) in [(0.0, 0.0), (0.25, 0.0), (0.5, 0.0), (0.75, 1.0), (1.0, 1.0)] {
                assert_eq!(control_value(name, value), Some(played), "{name} {value}");
            }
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
        assert_eq!(control_value(HRTF_MODE, 2.6), Some(3.0));
        assert_eq!(control_value(HRTF_MODE, 3.6), None);
        assert!(control_value(HRTF_MODE, -0.4).unwrap().is_sign_positive());
        // The whole HRTF path, as every graph played before the amount.
        let mut controls = with_defaults(&HashMap::new());
        controls.insert(HRTF_AMOUNT.into(), 1.0);
        // Every voicing plays through inputs 2 and 3, from the set the
        // graph loads for it.
        for (mode, playing, voicing) in [
            (0.0, "1", None),
            (1.0, "23", Some("natural")),
            (2.0, "23", Some("intense")),
            (3.0, "23", Some("separated")),
        ] {
            controls.insert(HRTF_MODE.into(), mode);
            assert_eq!(hrtf_voicing(mode).map(|(name, _)| name), voicing);
            let gains = internal_values(HRTF_AMOUNT, &controls);
            assert_eq!(gains, internal_values(HRTF_MODE, &controls));
            assert_eq!(gains.len(), 6);
            for (internal, gain) in gains {
                let input = internal.chars().last().unwrap();
                let wanted = if playing.contains(input) { 1.0 } else { 0.0 };
                assert_eq!(gain, wanted, "mode {mode} {internal}");
            }
        }
        // No HRTF path: the dry one alone, whatever the voicing.
        controls.insert(HRTF_AMOUNT.into(), 0.0);
        for mode in [1.0, 2.0, 3.0] {
            assert_eq!(hrtf_gains(mode, 0.0), [1.0, 0.0, 0.0]);
        }
        controls.insert("bigeq:low".into(), -12.0);
        assert_eq!(
            internal_values("bigeq:low", &controls),
            [("bigeq:low", -12.0)]
        );
        assert!(internal_values(AZIMUTH, &controls).is_empty());
        assert_eq!(control_value("bigeq:6k", 12.5), None);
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

    /// The limiter graph of Original sound on Bluetooth holds what BigLoud
    /// holds on a Bluetooth output with the compressor off: the limiter
    /// within the bounds of `bigsound.device-caps` for `bluez5`, the rest at
    /// the defaults. The bounds keep the ceiling at most at -1.5 dBTP,
    /// where AAC stops clipping, and the limiter on.
    #[test]
    fn limiter_graph_holds_bluetooth_ceiling() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../configs/wireplumber/80-bigsound.conf.in"
        );
        let config = std::fs::read_to_string(path).unwrap();
        let caps: HashMap<String, crate::metadata::Caps> = config
            .split_once("\nbigsound.device-caps = ")
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(body, _)| serde_json::from_str(&format!("{body}\n}}")).unwrap())
            .expect("a bigsound.device-caps section");
        let bluetooth = &caps["bluez5"];
        assert_eq!(bluetooth.hold("bigloud:ceiling_db", 0.0), -1.5);
        assert_eq!(bluetooth.hold(LIMITER, 0.0), 1.0);
        let compressor_off = with_defaults(&HashMap::from([("bigloud:amount".into(), 0.0)]));
        let mut wanted: Vec<(String, f64)> = all_values(&compressor_off)
            .into_iter()
            .filter(|(internal, _)| internal.starts_with("bigloud:"))
            .map(|(internal, value)| (internal.to_string(), bluetooth.hold(internal, value)))
            .collect();
        wanted.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            configured_controls(&config, "bigsound.limiter-graph"),
            wanted
        );
    }

    /// The graph WirePlumber loads starts every control where an entry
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
        // The dry paths' delay, which no entry sets: DRY_DELAY
        // samples at 48 kHz and half a sample, as PipeWire truncates it to
        // whole samples at the graph rate.
        let dry_delay = (hrtf::DRY_DELAY as f64 + 0.5) / 48000.0;
        for node in ["hrtf_dry_l", "hrtf_dry_r"] {
            wanted.push((format!("{node}:Delay (s)"), dry_delay));
        }
        // The correction starts flat, as a device without one renders it.
        wanted.extend(correction_values(None));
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
        // Its four convolvers hold the set of the default mode's voicing.
        let (voicing, _) = hrtf_voicing(HRTF.default).unwrap();
        let template = format!(
            "sadie-d1-az{}-el{}-{voicing}.wav",
            hrtf::AZIMUTH.default,
            hrtf::ELEVATION.default
        );
        assert_eq!(config.matches(&template).count(), 4);
        assert_eq!(config.matches("sadie-d1-az").count(), 4);
    }
}
