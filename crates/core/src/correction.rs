//! The corrections a listening device keeps: the equalizer of the person's
//! headphones, imported from a file (see [`crate::equalizer_apo`]), the
//! same on both ears, and what the hearing test found, one correction per
//! ear. Both play in the `correction_l` and `correction_r` nodes of the
//! device's graph (see [`crate::controls::correction_values`]).
//!
//! While a headphone correction plays, the device's profile plays without
//! its own equalizer curve (see [`crate::profiles::restore`]): the Headphones
//! profile's curve is a generic headphone voicing, and the file already
//! corrects these headphones.
use big_eq::correction::{response_db, Band, Kind, FREQ_HZ, GAIN_DB, PREAMP_DB, Q};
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
    /// The band of the correction label that plays it.
    fn band(&self) -> Band {
        Band {
            kind: self.kind.kind(),
            freq_hz: self.freq_hz as f32,
            q: self.q as f32,
            gain_db: self.gain_db as f32,
        }
    }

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

/// The tones of the hearing test, one octave apart.
pub const HEARING_HZ: [f64; 6] = [250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];

/// The levels a hearing threshold is taken at, in dBFS of the tone: below,
/// a tone is lost in any room's noise; above, it is loud on any volume.
pub const THRESHOLD_DB: big_bass::control::Control =
    big_bass::control::Control::new(-80.0, -20.0, -80.0);

/// The width of each band of a hearing correction: one octave, so that
/// neighbouring bands meet at their half gain.
const HEARING_Q: f64 = std::f64::consts::SQRT_2;

/// The most a hearing correction boosts one band, in dB.
pub const HEARING_BOOST_LIMIT: f64 = 6.0;

/// The rate the headroom of a hearing correction is worked out at; the
/// bands sit far below its Nyquist frequency.
const HEADROOM_RATE: f32 = 48000.0;

/// What the hearing test found: the quietest level, in dBFS, at which the
/// person heard each tone of [`HEARING_HZ`] in each ear, with headphones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hearing {
    /// The left ear's thresholds.
    pub left_db: [f64; 6],
    /// The right ear's thresholds.
    pub right_db: [f64; 6],
}

impl Hearing {
    /// Whether every threshold lies within [`THRESHOLD_DB`].
    pub fn valid(&self) -> bool {
        self.left_db
            .iter()
            .chain(&self.right_db)
            .all(|&threshold| within(THRESHOLD_DB, threshold))
    }

    /// The boost of each band, left ear then right: half the distance from
    /// the band's threshold to the ear's lowest, at most
    /// [`HEARING_BOOST_LIMIT`]. An ear hears its best tone unchanged and
    /// the others nearer to it.
    pub fn boosts(&self) -> [[f64; 6]; 2] {
        [&self.left_db, &self.right_db].map(|thresholds| {
            let best = thresholds.iter().copied().fold(f64::INFINITY, f64::min);
            thresholds.map(|threshold| (0.5 * (threshold - best)).min(HEARING_BOOST_LIMIT))
        })
    }

    /// The filters of each ear: a one-octave bell at each tone, boosted as
    /// [`Hearing::boosts`] says.
    pub fn filters(&self) -> [Vec<Filter>; 2] {
        self.boosts().map(|boosts| {
            HEARING_HZ
                .iter()
                .zip(boosts)
                .map(|(&freq_hz, gain_db)| Filter {
                    kind: FilterKind::Peaking,
                    freq_hz,
                    q: HEARING_Q,
                    gain_db,
                })
                .collect()
        })
    }

    /// How far the preamp of both ears drops so that nothing clips: the
    /// highest gain either ear's bands reach at any frequency. Neighbouring
    /// bells add up, so it can pass the largest boost; one cut for both
    /// ears keeps their balance.
    pub fn headroom_db(&self) -> f64 {
        let mut highest = 0.0_f64;
        for filters in self.filters() {
            let bands: Vec<Band> = filters.iter().map(Filter::band).collect();
            // 1/48 octave from 20 Hz to 20 kHz.
            for step in 0..=480 {
                let freq = 20.0 * 2.0_f32.powf(step as f32 / 48.0);
                highest = highest.max(response_db(HEADROOM_RATE, 0.0, &bands, freq));
            }
        }
        highest
    }
}

/// The corrections of one device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Corrections {
    /// The headphones' equalizer, imported from a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headphone: Option<Headphone>,
    /// What the hearing test found, which corrects each ear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hearing: Option<Hearing>,
}

impl Corrections {
    /// Whether the device has no correction.
    pub fn is_empty(&self) -> bool {
        self.headphone.is_none() && self.hearing.is_none()
    }

    /// The headphone correction while it plays: not turned off.
    pub fn headphone_playing(&self) -> Option<&Headphone> {
        self.headphone.as_ref().filter(|headphone| !headphone.off)
    }

    /// The corrections whose values the label plays; any other is dropped.
    pub(crate) fn valid_only(self) -> Self {
        Self {
            headphone: self.headphone.filter(Headphone::valid),
            hearing: self.hearing.filter(Hearing::valid),
        }
    }

    /// What the left and right channels play: the headphone correction on
    /// both, then each ear's hearing correction; `None` while flat.
    pub fn channels(&self) -> Option<[Channel; 2]> {
        let headphone = self.headphone_playing();
        if headphone.is_none() && self.hearing.is_none() {
            return None;
        }
        let mut channels: [Channel; 2] = Default::default();
        if let Some(headphone) = headphone {
            for channel in &mut channels {
                channel.preamp_db = headphone.preamp_db;
                channel.filters.clone_from(&headphone.filters);
            }
        }
        if let Some(hearing) = &self.hearing {
            let headroom = hearing.headroom_db();
            for (channel, filters) in channels.iter_mut().zip(hearing.filters()) {
                channel.preamp_db -= headroom;
                channel.filters.extend(filters);
            }
        }
        Some(channels)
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
                hearing: None,
            };
            assert_eq!(!corrections.valid_only().is_empty(), kept, "{headphone:?}");
        }
    }

    fn hearing() -> Hearing {
        Hearing {
            left_db: [-60.0, -60.0, -60.0, -50.0, -40.0, -60.0],
            right_db: [-70.0, -64.0, -66.0, -70.0, -70.0, -30.0],
        }
    }

    /// Half the distance to each ear's best threshold, capped at 6 dB: the
    /// right ear's -30 dB at 8 kHz is 40 dB from its best and takes 6.
    #[test]
    fn hearing_boosts_each_ear_alone() {
        assert_eq!(
            hearing().boosts(),
            [
                [0.0, 0.0, 0.0, 5.0, 6.0, 0.0],
                [0.0, 3.0, 2.0, 0.0, 0.0, 6.0]
            ]
        );
        let flat = Hearing {
            left_db: [-50.0; 6],
            right_db: [-20.0; 6],
        };
        assert_eq!(flat.boosts(), [[0.0; 6]; 2]);
        assert_eq!(flat.headroom_db(), 0.0);
    }

    /// Both ears drop by the highest gain either reaches: the left ear's
    /// bells at 2 and 4 kHz add up to 6.922 dB (the cookbook in float64,
    /// outside this code), past its largest boost.
    #[test]
    fn hearing_headroom_prevents_clipping() {
        let headroom = hearing().headroom_db();
        assert!((headroom - 6.922).abs() < 0.02, "{headroom}");
        let corrections = Corrections {
            headphone: None,
            hearing: Some(hearing()),
        };
        let [left, right] = corrections.channels().unwrap();
        assert_eq!(left.preamp_db, -headroom);
        assert_eq!(right.preamp_db, -headroom);
        assert_eq!(left.filters[3].gain_db, 5.0);
        assert_eq!(right.filters[5].gain_db, 6.0);
        assert_ne!(left.filters, right.filters);
    }

    #[test]
    fn thresholds_outside_the_range_are_refused() {
        let table = [
            (-80.0, true),
            (-20.0, true),
            (-80.5, false),
            (-19.0, false),
            (f64::NAN, false),
            (f64::NEG_INFINITY, false),
        ];
        for (threshold, kept) in table {
            let mut tested = hearing();
            tested.right_db[2] = threshold;
            assert_eq!(tested.valid(), kept, "{threshold}");
        }
    }

    /// The headphone correction plays first on both ears, the hearing
    /// bands after it, and the preamps add up; turned off, only the
    /// hearing correction plays.
    #[test]
    fn headphone_and_hearing_play_together() {
        let mut corrections = Corrections {
            headphone: Some(headphone(FILTERS_LIMIT)),
            hearing: Some(hearing()),
        };
        let [left, _] = corrections.channels().unwrap();
        assert_eq!(left.filters.len(), FILTERS_LIMIT + HEARING_HZ.len());
        assert!(left.filters.len() <= big_eq::correction::BANDS);
        assert!((left.preamp_db - (-6.0 - 6.922)).abs() < 0.02);
        corrections.headphone.as_mut().unwrap().off = true;
        let [left, _] = corrections.channels().unwrap();
        assert_eq!(left.filters.len(), HEARING_HZ.len());
        corrections.hearing = None;
        assert!(corrections.channels().is_none());
        assert!(!corrections.is_empty());
    }

    #[test]
    fn headphone_plays_on_both_channels() {
        let corrections = Corrections {
            headphone: Some(headphone(3)),
            hearing: None,
        };
        let [left, right] = corrections.channels().unwrap();
        assert_eq!(left, right);
        assert_eq!((left.preamp_db, left.filters.len()), (-6.0, 3));
        assert!(Corrections::default().channels().is_none());
    }
}
