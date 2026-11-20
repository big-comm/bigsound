//! Each microphone's volume as the microphone app levels it: whether a
//! calibration pass set it for somebody's voice, and the range its level
//! daemon moves it inside while it follows that voice. The app keeps both
//! in its settings by the microphone's `node.name`; this crate reads them
//! through the app's command line, found beside the running executable.

use crate::{tool, Error};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::Duration;

/// How one microphone's volume is leveled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leveling {
    /// A calibration pass set the volume for somebody's voice.
    pub calibrated: bool,
    /// The lowest and highest volume, in percent, the level daemon moves
    /// the microphone between; `None` while it keeps the volume still.
    pub range: Option<(u32, u32)>,
}

#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    mic_calibration: Calibrations,
}

#[derive(Default, Deserialize)]
struct Calibrations {
    #[serde(default)]
    devices: BTreeMap<String, Calibration>,
}

/// What the app keeps of a pass, as `wpctl` volume fractions, 0 to 3.
#[derive(Deserialize)]
struct Calibration {
    #[serde(default)]
    volume: f64,
    min_volume: Option<f64>,
    max_volume: Option<f64>,
}

impl Calibration {
    fn leveling(&self) -> Leveling {
        let percent = |fraction: f64| {
            (fraction.is_finite() && (0.0..=3.0).contains(&fraction))
                .then(|| (fraction * 100.0).round() as u32)
        };
        let range = match (
            self.min_volume.and_then(percent),
            self.max_volume.and_then(percent),
        ) {
            // Bounds that round to one percentage are one level, no range.
            (Some(low), Some(high)) if low < high => Some((low, high)),
            _ => None,
        };
        Leveling {
            calibrated: self.volume.is_finite() && self.volume > 0.0,
            range,
        }
    }
}

/// How long reading the settings may take.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long writing a range may take: it waits for the settings' lock.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(15);

/// The leveling of each microphone the app keeps one for, by `node.name`,
/// from the settings `printed`.
fn parse(printed: &[u8]) -> Result<BTreeMap<String, Leveling>, String> {
    let settings: Settings = serde_json::from_slice(printed).map_err(|e| e.to_string())?;
    Ok(settings
        .mic_calibration
        .devices
        .iter()
        .map(|(name, calibration)| (name.clone(), calibration.leveling()))
        .collect())
}

/// The leveling of each microphone the app keeps one for, by `node.name`.
///
/// # Errors
///
/// [`Error::Failed`] when the command line cannot read the settings, or
/// prints what is no such answer.
pub fn read() -> Result<BTreeMap<String, Leveling>, Error> {
    let failed = |e: &dyn std::fmt::Display| {
        Error::Failed(format!("{} settings: {e}", tool::MICROPHONE_CLI))
    };
    let printed = tool::output(
        tool::beside(tool::MICROPHONE_CLI)?,
        &["settings"],
        READ_TIMEOUT,
    )
    .map_err(|e| failed(&e))?;
    parse(&printed).map_err(|e| failed(&e))
}

/// The level daemon follows the voice on `microphone`, a `node.name`,
/// between the two volumes of `range` in percent, or keeps its volume
/// still for `None`.
///
/// # Errors
///
/// [`Error::Failed`] when the command line refuses the range or the
/// microphone, or cannot save: nothing changed then.
pub fn set_range(microphone: &str, range: Option<(u32, u32)>) -> Result<(), Error> {
    let bounds = range.map(|(low, high)| [low.to_string(), high.to_string()]);
    let mut args = vec!["level-range"];
    match &bounds {
        Some([low, high]) => args.extend([low.as_str(), high.as_str()]),
        None => args.push("off"),
    }
    args.push(microphone);
    tool::output(tool::beside(tool::MICROPHONE_CLI)?, &args, CHANGE_TIMEOUT)
        .map(drop)
        .map_err(|e| Error::Failed(format!("{} {}: {e}", tool::MICROPHONE_CLI, args.join(" "))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oracle: the microphone app's own reading of a pass, a volume above
    /// zero, and of a range, both bounds within 0 to 3 and apart once
    /// rounded to percent (`calibration_window` of its Python window).
    #[test]
    fn leveling_read_from_settings() {
        let printed = br#"{"mic_calibration":{"devices":{
            "calibrated":{"volume":1.4},
            "ranged":{"volume":1.4,"min_volume":0.9,"max_volume":2.1},
            "drawn by hand":{"volume":0.0,"min_volume":0.5,"max_volume":1.0},
            "one level":{"volume":1.0,"min_volume":1.001,"max_volume":1.004},
            "half a range":{"volume":1.0,"min_volume":0.5},
            "past 300 %":{"volume":1.0,"min_volume":0.5,"max_volume":3.5}
        }},"noise_reduction":{"enabled":true}}"#;
        let read = parse(printed).unwrap();
        let leveling = |calibrated, range| Leveling { calibrated, range };
        assert_eq!(read["calibrated"], leveling(true, None));
        assert_eq!(read["ranged"], leveling(true, Some((90, 210))));
        assert_eq!(read["drawn by hand"], leveling(false, Some((50, 100))));
        assert_eq!(read["one level"], leveling(true, None));
        assert_eq!(read["half a range"], leveling(true, None));
        assert_eq!(read["past 300 %"], leveling(true, None));
        assert!(parse(b"{}").unwrap().is_empty());
        assert!(parse(b"{broken").is_err());
        assert!(parse(br#"{"mic_calibration":{"devices":3}}"#).is_err());
    }
}
