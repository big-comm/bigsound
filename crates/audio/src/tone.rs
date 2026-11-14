// SPDX-License-Identifier: GPL-3.0-or-later
//! A short tone on one channel of one output, to find which speaker is which.
//!
//! A playback stream of a single channel whose position is the one under test,
//! with `stream.dont-remix` so it is linked to that one port of the output and
//! not spread over the others. It plays one second and drains; the thread drops
//! it when the server says it has drained or that it could not play at all.

use pipewire as pw;
use pw::spa;

/// The node name, which the graph shows while the tone plays.
pub const TEST_TONE_NODE: &str = "bigsound.test-tone";

const RATE: u32 = 48_000;
/// One second.
const LENGTH: u32 = RATE;
/// 20 ms ramps at both ends: a sine that starts or stops at full level clicks.
const FADE: u32 = RATE / 50;
/// −12 dBFS: clearly audible, and well away from clipping a filter downstream.
const AMPLITUDE: f32 = 0.25;
const PITCH: f32 = 440.0;
/// Inside every subwoofer's band: their crossovers sit at 80 Hz and above.
const LOW_PITCH: f32 = 60.0;

/// What the process callback keeps between quanta.
struct Playing {
    pitch: f32,
    frame: u32,
    flushed: bool,
    /// Which tone this is, so a late report of an older one is ignored.
    tone: u64,
    done: pw::channel::Sender<u64>,
}

/// One tone playing, dropped to stop it.
pub(crate) struct Tone {
    // The listener before the stream: its hook points into it.
    _listener: pw::stream::StreamListener<Playing>,
    _stream: pw::stream::StreamRc,
}

impl Tone {
    /// Start a tone on `position` (`SPA_AUDIO_CHANNEL_*`) of the output whose
    /// serial is `target`. `done` receives `tone` once it is over.
    ///
    /// # Errors
    /// PipeWire's own words if the stream cannot be created or connected.
    pub(crate) fn play(
        core: &pw::core::CoreRc,
        target: &str,
        position: u32,
        tone: u64,
        done: pw::channel::Sender<u64>,
    ) -> Result<Self, pw::Error> {
        let stream =
            pw::stream::StreamRc::new(core.clone(), TEST_TONE_NODE, tone_properties(target))?;
        let pitch = if position == spa::sys::SPA_AUDIO_CHANNEL_LFE {
            LOW_PITCH
        } else {
            PITCH
        };
        let listener = stream
            .add_local_listener_with_user_data(Playing {
                pitch,
                frame: 0,
                flushed: false,
                tone,
                done,
            })
            .process(|stream, playing| playing.fill(stream))
            .drained(|_, playing| {
                let _ = playing.done.send(playing.tone);
            })
            .state_changed(|_, playing, _, now| {
                // WirePlumber destroys a stream whose target is gone, and a
                // stream it never linked is a tone that will never drain.
                if matches!(
                    now,
                    pw::stream::StreamState::Error(_) | pw::stream::StreamState::Unconnected
                ) {
                    let _ = playing.done.send(playing.tone);
                }
            })
            .register()?;

        let bytes = mono_format(position)?;
        let Some(pod) = spa::pod::Pod::from_bytes(&bytes) else {
            return Err(pw::Error::CreationFailed);
        };
        stream.connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [pod],
        )?;
        Ok(Self {
            _listener: listener,
            _stream: stream,
        })
    }
}

impl Playing {
    /// One quantum, on the realtime thread: the next samples of the tone, and a
    /// flush once all of it is written.
    fn fill(&mut self, stream: &pw::stream::Stream) {
        if self.frame >= LENGTH {
            if !self.flushed {
                self.flushed = true;
                let _ = stream.flush(true);
            }
            return;
        }
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let requested = usize::try_from(buffer.requested()).unwrap_or(usize::MAX);
        let Some(data) = buffer.datas_mut().first_mut() else {
            return;
        };
        let mut written = 0_u32;
        if let Some(bytes) = data.data() {
            let room = bytes.len() / 4;
            let room = if requested > 0 {
                room.min(requested)
            } else {
                room
            };
            for sample in bytes.as_chunks_mut::<4>().0.iter_mut().take(room) {
                if self.frame >= LENGTH {
                    break;
                }
                *sample = level(self.frame, self.pitch).to_le_bytes();
                self.frame += 1;
                written += 1;
            }
        }
        let chunk = data.chunk_mut();
        *chunk.offset_mut() = 0;
        *chunk.stride_mut() = 4;
        *chunk.size_mut() = written * 4;
    }
}

/// What the tone's stream says about itself, aimed at `target`.
fn tone_properties(target: &str) -> pw::properties::PropertiesBox {
    pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::APP_ID => crate::OUR_APP_ID,
        *pw::keys::APP_NAME => "BigSound",
        *pw::keys::NODE_NAME => TEST_TONE_NODE,
        *pw::keys::TARGET_OBJECT => target,
        // On that output or nowhere: falling back to the default would play the
        // test on a speaker the person is not testing. Reconnecting is off too,
        // or WirePlumber turns a tone aimed at the default output into one
        // following the default, which `dont-fallback` then destroys.
        "node.dont-fallback" => "true",
        "node.dont-reconnect" => "true",
        "stream.dont-remix" => "true",
        // A volume WirePlumber saved for this stream would make one test
        // quieter than the next.
        "state.restore-props" => "false",
    }
}

/// The tone's format: one channel of 32-bit float at [`RATE`], in `position`.
fn mono_format(position: u32) -> Result<Vec<u8>, pw::Error> {
    let mut audio = spa::param::audio::AudioInfoRaw::new();
    audio.set_format(spa::param::audio::AudioFormat::F32LE);
    audio.set_rate(RATE);
    audio.set_channels(1);
    let mut map = [0; spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
    map[0] = position;
    audio.set_position(map);
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::EnumFormat.as_raw(),
            properties: audio.into(),
        }),
    )
    .map_err(|_| pw::Error::CreationFailed)?
    .0
    .into_inner();
    Ok(bytes)
}

/// The tone's sample at `frame`: a sine with a raised-cosine ramp at each end.
fn level(frame: u32, pitch: f32) -> f32 {
    let edge = frame.min(LENGTH.saturating_sub(frame + 1));
    let ramp = if edge < FADE {
        0.5 - 0.5 * (std::f32::consts::PI * edge as f32 / FADE as f32).cos()
    } else {
        1.0
    };
    let phase = std::f32::consts::TAU * pitch * frame as f32 / RATE as f32;
    AMPLITUDE * ramp * phase.sin()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Silent at both ends, so neither the start nor the stop clicks, and
    /// never above its level in between.
    #[test]
    fn tone_ramps_in_and_out() {
        assert!(level(0, PITCH).abs() < 1e-6);
        assert!(level(LENGTH - 1, PITCH).abs() < 1e-6);
        let loudest = (0..LENGTH)
            .map(|frame| level(frame, PITCH).abs())
            .fold(0.0_f32, f32::max);
        assert!((loudest - AMPLITUDE).abs() < 1e-3, "peak {loudest}");
    }
}
