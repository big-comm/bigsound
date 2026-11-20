//! The corrections a listening device keeps: the equalizer of the person's
//! headphones, imported from a file (see [`crate::equalizer_apo`]). It
//! plays in the `correction_l` and `correction_r` nodes of the device's
//! graph (see [`crate::controls::correction_values`]), the same on both
//! channels.
//!
//! While a headphone correction plays, the device's profile plays without
//! its own equalizer curve (see [`crate::profiles::restore`]): the Headphones
//! profile's curve is a generic headphone voicing, and the file already
//! corrects these headphones.
use big_eq::correction::{Kind, FREQ_HZ, GAIN_DB, PREAMP_DB, Q};
use serde::{Deserialize, Serialize};

/// The most filters a headphone correction holds: as many as every
/// AutoEq result has.
pub const FILTERS_LIMIT: usize = 10;

/// The longest name kept for a correction, in bytes.
pub const NAME_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// The shape of a filter, as the Equalizer APO format names them: `PK`,
/// `LSC` and `HSC`.
pub enum FilterKind {
    /// A bell around the frequency.
    Peaking,
    /// A shelf below the frequency.
    LowShelf,
    /// A shelf above the frequency.
    HighShelf,
}

impl FilterKind {
    /// The correction label's kind.
    fn kind(self) -> Kind {
        match self {
            Self::Peaking => Kind::Peaking,
            Self::LowShelf => Kind::LowShelf,
            Self::HighShelf => Kind::HighShelf,
        }
    }

    /// The value of the correction label's kind control.
    pub fn control(self) -> f64 {
        self.kind().control()
    }
}

/// One filter: a peak's centre or a shelf's corner, its Q and its gain.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    /// Its shape.
    pub kind: FilterKind,
    /// In hertz.
    pub freq_hz: f64,
    /// The cookbook's Q: a bell's width, a shelf's slope.
    pub q: f64,
    /// In dB.
    pub gain_db: f64,
}

impl Filter {
    /// Whether every value is within what the correction label plays.
    pub fn valid(&self) -> bool {
        within(FREQ_HZ, self.freq_hz) && within(Q, self.q) && within(GAIN_DB, self.gain_db)
    }
}

/// Whether `value` lies within `control`'s range.
pub(crate) fn within(control: big_bass::control::Control, value: f64) -> bool {
    value.is_finite() && (control.min..=control.max).contains(&value)
}

/// A headphone correction: the file's preamp and filters, applied to both
/// channels, and the name the person knows it by (the file's).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Headphone {
    /// What the window and the command line call it.
    pub name: String,
    /// The gain ahead of the filters, in dB.
    pub preamp_db: f64,
    /// At most [`FILTERS_LIMIT`].
    pub filters: Vec<Filter>,
    /// Kept but not played: the person turned it off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

impl Headphone {
    /// Whether it fits the correction label: at most [`FILTERS_LIMIT`]
    /// filters, every value in range, and a name of 1 to [`NAME_LIMIT`]
    /// bytes without control characters.
    pub fn valid(&self) -> bool {
        !self.name.is_empty()
            && self.name.len() <= NAME_LIMIT
            && !self.name.chars().any(char::is_control)
            && within(PREAMP_DB, self.preamp_db)
            && self.filters.len() <= FILTERS_LIMIT
            && self.filters.iter().all(Filter::valid)
    }
}

/// What one channel of the correction label plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    /// The gain ahead of the filters, in dB.
    pub preamp_db: f64,
    /// At most [`big_eq::correction::BANDS`].
    pub filters: Vec<Filter>,
}

/// The corrections of one device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Corrections {
    /// The headphones' equalizer, imported from a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headphone: Option<Headphone>,
}

impl Corrections {
    /// Whether the device has no correction.
    pub fn is_empty(&self) -> bool {
        self.headphone.is_none()
    }

    /// The headphone correction while it plays: not turned off.
    pub fn headphone_playing(&self) -> Option<&Headphone> {
        self.headphone.as_ref().filter(|headphone| !headphone.off)
    }

    /// The corrections whose values the label plays; any other is dropped.
    pub(crate) fn valid_only(self) -> Self {
        Self {
            headphone: self.headphone.filter(Headphone::valid),
        }
    }

    /// What the left and right channels play: the headphone correction,
    /// the same on both; `None` while flat.
    pub fn channels(&self) -> Option<[Channel; 2]> {
        let headphone = self.headphone_playing()?;
        let channel = Channel {
            preamp_db: headphone.preamp_db,
            filters: headphone.filters.clone(),
        };
        Some([channel.clone(), channel])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headphone(filters: usize) -> Headphone {
        let filter = Filter {
            kind: FilterKind::Peaking,
            freq_hz: 1000.0,
            q: 1.4,
            gain_db: -3.0,
        };
        Headphone {
            name: "HD 600".into(),
            preamp_db: -6.0,
            filters: vec![filter; filters],
            off: false,
        }
    }

    #[test]
    fn invalid_corrections_are_dropped() {
        let mut bad_name = headphone(1);
        bad_name.name = "a\nb".into();
        let mut loud = headphone(1);
        loud.filters[0].gain_db = 20.5;
        let mut nan = headphone(1);
        nan.preamp_db = f64::NAN;
        let table = [
            (headphone(FILTERS_LIMIT), true),
            (headphone(0), true),
            (headphone(FILTERS_LIMIT + 1), false),
            (bad_name, false),
            (loud, false),
            (nan, false),
        ];
        for (headphone, kept) in table {
            let corrections = Corrections {
                headphone: Some(headphone.clone()),
            };
            assert_eq!(!corrections.valid_only().is_empty(), kept, "{headphone:?}");
        }
    }

    #[test]
    fn headphone_plays_on_both_channels() {
        let corrections = Corrections {
            headphone: Some(headphone(3)),
        };
        let [left, right] = corrections.channels().unwrap();
        assert_eq!(left, right);
        assert_eq!((left.preamp_db, left.filters.len()), (-6.0, 3));
        assert!(Corrections::default().channels().is_none());
    }
}
