// SPDX-License-Identifier: GPL-3.0-or-later
//! The format a node runs at, from its `Format` param: what a sound card was
//! opened with, or what a program sends.

use pipewire::spa;
use spa::param::audio::{AudioFormat as SpaAudioFormat, AudioInfoRaw};
use spa::param::format::{MediaSubtype, MediaType};
use spa::pod::Pod;

/// Raw audio as a node carries it right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    /// SPA's short name of the sample format, as `pw-top` prints it: `S16LE`,
    /// `S32LE`, `F32LE`, `F32P` (planar).
    pub sample_format: String,
    /// How many channels, at least 1.
    pub channels: u32,
    /// Samples per second per channel. `None` when the node leaves the rate to
    /// the graph it runs in, as a stream or a loopback may; a sound card
    /// always names one.
    pub rate: Option<u32>,
}

/// Read a `Format` param. `None` for anything that is not raw audio with a
/// known sample format and channels: IEC958 passthrough, DSD, and a format
/// the node has not settled yet.
#[must_use]
pub(crate) fn format_from_pod(pod: &Pod) -> Option<AudioFormat> {
    let (media_type, media_subtype) = spa::param::format_utils::parse_format(pod).ok()?;
    if media_type != MediaType::Audio || media_subtype != MediaSubtype::Raw {
        return None;
    }
    let mut info = AudioInfoRaw::new();
    info.parse(pod).ok()?;
    let sample_format = info.format();
    if sample_format == SpaAudioFormat::Unknown
        || sample_format == SpaAudioFormat::Encoded
        || info.channels() == 0
        // SPA reads both as signed integers: -1 arrives as u32::MAX.
        || i32::try_from(info.channels()).is_err()
        || i32::try_from(info.rate()).is_err()
    {
        return None;
    }
    // libspa names a format only through `Debug`, from SPA's own type table,
    // and calls one it does not know "Unsupported".
    let name = format!("{sample_format:?}");
    Some(AudioFormat {
        sample_format: name.strip_prefix("AudioFormat::")?.to_owned(),
        channels: info.channels(),
        rate: (info.rate() > 0).then_some(info.rate()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pod::{property, serialize};
    use spa::pod::{Object, Value};
    use spa::utils::Id;

    /// A `Format` object with these media types and raw audio fields; a
    /// field left `None` is not in the param.
    fn format_pod(
        subtype: u32,
        sample_format: Option<SpaAudioFormat>,
        channels: Option<i32>,
        rate: Option<i32>,
    ) -> Vec<u8> {
        let mut properties = vec![
            property(
                spa::sys::SPA_FORMAT_mediaType,
                Value::Id(Id(spa::sys::SPA_MEDIA_TYPE_audio)),
            ),
            property(spa::sys::SPA_FORMAT_mediaSubtype, Value::Id(Id(subtype))),
        ];
        if let Some(sample_format) = sample_format {
            properties.push(property(
                spa::sys::SPA_FORMAT_AUDIO_format,
                Value::Id(Id(sample_format.as_raw())),
            ));
        }
        if let Some(channels) = channels {
            properties.push(property(
                spa::sys::SPA_FORMAT_AUDIO_channels,
                Value::Int(channels),
            ));
        }
        if let Some(rate) = rate {
            properties.push(property(spa::sys::SPA_FORMAT_AUDIO_rate, Value::Int(rate)));
        }
        serialize(&Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_Format,
            properties,
        }))
        .expect("a format serializes")
    }

    const RAW: u32 = spa::sys::SPA_MEDIA_SUBTYPE_raw;

    fn parsed(bytes: &[u8]) -> Option<AudioFormat> {
        format_from_pod(Pod::from_bytes(bytes).expect("valid pod"))
    }

    /// Oracle for the names: `pw-top` prints the same SPA short names for
    /// these formats (`S32LE 2 48000` on an HDA card, `F32P 1 48000` on a
    /// filter's capture stream).
    #[test]
    fn raw_formats_read() {
        let cases = [
            ("HDA card", SpaAudioFormat::S32LE, 2, Some(48_000), "S32LE"),
            (
                "planar float",
                SpaAudioFormat::F32P,
                1,
                Some(44_100),
                "F32P",
            ),
            ("surround", SpaAudioFormat::S16LE, 6, Some(48_000), "S16LE"),
            (
                "rate left to the graph",
                SpaAudioFormat::S16LE,
                2,
                None,
                "S16LE",
            ),
        ];
        for (case, sample_format, channels, rate, name) in cases {
            let bytes = format_pod(
                RAW,
                Some(sample_format),
                Some(channels),
                rate.map(|r| r as i32),
            );
            let expected = AudioFormat {
                sample_format: name.to_owned(),
                channels: channels as u32,
                rate,
            };
            assert_eq!(parsed(&bytes), Some(expected), "{case}");
        }
    }

    #[test]
    fn other_formats_refused() {
        let iec958 = spa::sys::SPA_MEDIA_SUBTYPE_iec958;
        let s16 = Some(SpaAudioFormat::S16LE);
        let cases = [
            (
                "passthrough",
                format_pod(iec958, None, Some(2), Some(48_000)),
            ),
            ("no channels", format_pod(RAW, s16, Some(0), Some(48_000))),
            (
                "no sample format",
                format_pod(RAW, None, Some(2), Some(48_000)),
            ),
            (
                "unknown sample format",
                format_pod(RAW, Some(SpaAudioFormat(0x7fff)), Some(2), Some(48_000)),
            ),
        ];
        for (case, bytes) in cases {
            assert_eq!(parsed(&bytes), None, "{case}");
        }
    }
}
