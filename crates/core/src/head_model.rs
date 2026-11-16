//! The head model the HRTF stage plays: a bundled one or a SOFA file the
//! person loaded (see `heads.rs`), and how profiles name it.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::controls::{AZIMUTH, ELEVATION};
use crate::heads;
use big_bass::control::hrtf;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A head model that comes with BigSound, by the name profiles, D-Bus and
/// the WirePlumber configuration use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Bundled {
    /// SADIE II subject D1.
    #[serde(rename = "Neumann KU100")]
    Ku100,
    /// SADIE II subject D2.
    #[serde(rename = "KEMAR")]
    Kemar,
}

impl Bundled {
    /// Every bundled model, in the order the list shows them.
    pub const ALL: [Bundled; 2] = [Bundled::Ku100, Bundled::Kemar];

    /// The name profiles, D-Bus and the WirePlumber configuration use.
    pub fn name(self) -> &'static str {
        match self {
            Bundled::Ku100 => "Neumann KU100",
            Bundled::Kemar => "KEMAR",
        }
    }
}

/// The measured head whose impulse responses the HRTF stage plays. Each
/// graph holds one model's; switching loads the graph again (see
/// [`crate::metadata::entry_key`]). Stored as a bundled model's name or as
/// `{"sofa": {"name": …, "sha256": …}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HeadModel {
    /// One that comes with BigSound.
    Bundled(Bundled),
    /// A SOFA file the person loaded (see [`heads`]).
    Own {
        /// The stored file.
        sofa: heads::Sofa,
    },
}

impl Default for HeadModel {
    fn default() -> Self {
        HeadModel::Bundled(Bundled::Ku100)
    }
}

#[cfg(test)]
pub(crate) const KU100: HeadModel = HeadModel::Bundled(Bundled::Ku100);
#[cfg(test)]
pub(crate) const KEMAR: HeadModel = HeadModel::Bundled(Bundled::Kemar);

impl HeadModel {
    /// What SetHeadModel takes and the WirePlumber metadata carries: a
    /// bundled model's name, or `sofa:` and the file's sha256.
    pub fn id(&self) -> String {
        match self {
            HeadModel::Bundled(model) => model.name().to_string(),
            HeadModel::Own { sofa } => format!("sofa:{}", sofa.sha256),
        }
    }

    /// The model `id` names, when it is bundled or stored.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.strip_prefix("sofa:") {
            Some(sha256) => heads::find(sha256).map(|sofa| HeadModel::Own { sofa }),
            None => Bundled::ALL
                .into_iter()
                .find(|model| model.name() == id)
                .map(HeadModel::Bundled),
        }
    }

    /// `self` as stored, or the default when it names a SOFA file that is
    /// not; `source` says where it was read.
    pub(crate) fn or_default(self, source: &std::path::Path) -> Self {
        let HeadModel::Own { sofa } = &self else {
            return self;
        };
        match heads::find(&sofa.sha256) {
            Some(sofa) => HeadModel::Own { sofa },
            None => {
                eprintln!(
                    "bigsound-daemon: {}: head model file '{}' ({}) is not in {}; playing the default",
                    source.display(),
                    sofa.name,
                    sofa.sha256,
                    heads::dir().display()
                );
                HeadModel::default()
            }
        }
    }
}

/// Where the virtual speakers stand, a point of the grid of
/// [`big_bass::control::hrtf`]: each graph holds the sets of one head model
/// at one angle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Angle {
    /// Degrees from the front, to either side.
    pub azimuth: f64,
    /// Degrees above the horizon, below when negative.
    pub elevation: f64,
}

impl Angle {
    /// The angle `controls` name.
    pub fn of(controls: &HashMap<String, f64>) -> Self {
        Angle {
            azimuth: controls[AZIMUTH],
            elevation: controls[ELEVATION],
        }
    }

    /// Every angle of the grid.
    pub fn grid() -> impl Iterator<Item = Angle> {
        hrtf::ELEVATIONS.into_iter().flat_map(|elevation| {
            hrtf::AZIMUTHS
                .into_iter()
                .map(move |azimuth| Angle { azimuth, elevation })
        })
    }

    /// What the file names of the sets at this angle hold, `az47-el0`, as
    /// `processing.lua` builds them.
    pub(crate) fn stem(self) -> String {
        format!("az{}-el{}", self.azimuth, self.elevation)
    }
}

/// A profile's HRTF stage: `{"model": "KEMAR"}`, or a SOFA file the person
/// loaded, `{"sofa": {"name": …, "sha256": …}}`. A preset file also carries
/// that file, base64-encoded, in `sofa.data`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "HrtfFile", into = "HrtfFile")]
pub struct Hrtf {
    /// The head model it plays.
    pub model: HeadModel,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum HrtfFile {
    Model { model: Bundled },
    Sofa { sofa: heads::Sofa },
}

impl From<HrtfFile> for Hrtf {
    fn from(file: HrtfFile) -> Self {
        let model = match file {
            HrtfFile::Model { model } => HeadModel::Bundled(model),
            HrtfFile::Sofa { sofa } => HeadModel::Own { sofa },
        };
        Hrtf { model }
    }
}

impl From<Hrtf> for HrtfFile {
    fn from(hrtf: Hrtf) -> Self {
        match hrtf.model {
            HeadModel::Bundled(model) => HrtfFile::Model { model },
            HeadModel::Own { sofa } => HrtfFile::Sofa { sofa },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjustments;

    #[test]
    fn head_model_parses_name_and_sofa() {
        let old: adjustments::Adjustment =
            serde_json::from_str(r#"{"device": "d", "profile": "p", "head_model": "KEMAR"}"#)
                .unwrap();
        assert_eq!(old.head_model, Some(KEMAR));
        let own = HeadModel::Own {
            sofa: heads::Sofa {
                name: "a.sofa".into(),
                sha256: "0".repeat(64),
            },
        };
        let text = serde_json::to_string(&own).unwrap();
        assert_eq!(serde_json::from_str::<HeadModel>(&text).unwrap(), own);
    }
}
