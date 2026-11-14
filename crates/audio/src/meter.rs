// SPDX-License-Identifier: GPL-3.0-or-later
//! Peak level of one node, for as long as somebody is looking at it.
//!
//! **A tap is not free and the cost is not CPU.** Taking `max(abs)` over a
//! quantum is noise next to what the graph is already doing. What a tap costs is
//! that it is a node with ports and links (churn in the graph every time a card
//! opens), and that **a tap on a sink's monitor holds that device awake**, so a
//! meter left running is a laptop that never suspends its sound card.
//!
//! So a tap exists only while a row that can have signal is on screen, and it
//! goes when the row does. And it says whose it is from its very first frame:
//! the recording lists count capture streams, and a meter that
//! did not identify itself would list BigSound as recording the very output
//! the person is looking at.

// allow-noisy-log: diagnostics go through `log`; the program using the crate picks the level.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::spa;

use crate::graph::GlobalId;

/// How often a level is worth sending up.
///
/// The eye reads a meter as movement rather than as numbers, and 25 Hz is
/// already smoother than a bar redrawn on a 60 Hz screen can show. The stream
/// wakes at the graph's quantum, often 200 Hz or more, and forwarding all of
/// it would be forty widget updates per second per row, for a difference nobody
/// can see.
const AT_MOST: Duration = Duration::from_millis(40);

/// What a running tap needs to keep between callbacks.
struct Tap {
    node: GlobalId,
    format: spa::param::audio::AudioInfoRaw,
    /// The loudest sample since the last report, so that a peak between two
    /// reports is not lost: a meter that samples instead of tracking misses
    /// exactly the transient it exists to show.
    peak: f32,
    sent_at: Instant,
    levels: flume::Sender<crate::AudioEvent>,
}

/// One live tap, dropped to stop metering.
pub(crate) struct Meter {
    // The listener before the stream: its hook points into it. `StreamRc`
    // rather than the borrowed box, because a tap outlives the call that
    // started it and shares the connection's core.
    _listener: pw::stream::StreamListener<Tap>,
    _stream: pw::stream::StreamRc,
}

impl Meter {
    /// Start listening to `node`.
    ///
    /// `of_a_sink` says which end to take: an output is metered on what it is
    /// playing, which is its monitor, and an input on what it is hearing.
    ///
    /// # Errors
    /// PipeWire's own words if the stream cannot be created or connected.
    pub(crate) fn open(
        core: &pw::core::CoreRc,
        node: GlobalId,
        target: &str,
        of_a_sink: bool,
        levels: flume::Sender<crate::AudioEvent>,
    ) -> Result<Self, pw::Error> {
        let props = tap_properties(target, of_a_sink);
        let stream = pw::stream::StreamRc::new(core.clone(), "bigsound.meter", props)?;

        let listener = stream
            .add_local_listener_with_user_data(Tap {
                node,
                format: spa::param::audio::AudioInfoRaw::default(),
                peak: 0.0,
                sent_at: Instant::now(),
                levels,
            })
            .param_changed(|_, tap, id, param| tap.read_format(id, param))
            .process(|stream, tap| tap.take_level(stream))
            .register()?;

        let bytes = f32_format()?;
        let Some(pod) = spa::pod::Pod::from_bytes(&bytes) else {
            return Err(pw::Error::CreationFailed);
        };
        stream.connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut [pod],
        )?;

        Ok(Self {
            _listener: listener,
            _stream: stream,
        })
    }
}

impl Tap {
    /// The format the stream settled on, which says how to read its buffers.
    fn read_format(&mut self, id: u32, param: Option<&spa::pod::Pod>) {
        let Some(param) = param.filter(|_| id == spa::param::ParamType::Format.as_raw()) else {
            return;
        };
        let Ok((media_type, media_subtype)) = spa::param::format_utils::parse_format(param) else {
            return;
        };
        if media_type == spa::param::format::MediaType::Audio
            && media_subtype == spa::param::format::MediaSubtype::Raw
        {
            let _ = self.format.parse(param);
        }
    }

    /// One quantum, on the realtime thread: track the peak, and send it up at
    /// most every [`AT_MOST`].
    fn take_level(&mut self, stream: &pw::stream::Stream) {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        for data in buffer.datas_mut() {
            let Some(bytes) = data.data() else { continue };
            self.peak = self.peak.max(loudest(bytes));
        }
        if self.sent_at.elapsed() < AT_MOST {
            return;
        }
        self.sent_at = Instant::now();
        let peak = std::mem::take(&mut self.peak);
        // Never block the audio thread on a reader that is behind: a
        // level is worth nothing a moment later anyway.
        let _ = self.levels.try_send(crate::AudioEvent::Level {
            node: self.node,
            peak,
        });
    }
}

/// What a tap says about itself, on `target`, from its sink's monitor when
/// `of_a_sink`.
fn tap_properties(target: &str, of_a_sink: bool) -> pw::properties::PropertiesBox {
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        // **Every mark upstream documents for "this is monitoring", because
        // the readers are not all ours.** Our own classifier is satisfied by
        // `media.role=monitor` and the application id, and that was all this
        // carried, so every other tool on the machine counted these taps as
        // an application recording. Measured through the PulseAudio
        // compatibility layer with a card open: `pactl list source-outputs`
        // reported three streams named after the application, with
        // `media.category = Capture`, which is exactly what pavucontrol's
        // Recording tab, plasma-pa and GNOME's microphone indicator read. A
        // mixer whose own level bar makes it look like a recorder is the
        // recording list problem from the other side.
        //
        // `stream.monitor` is the key PipeWire documents for it and the one
        // the Pulse layer forwards; `Monitor` is a documented value of
        // `media.category` beside Playback and Capture. The direction is
        // passed to `connect` explicitly below, so naming the category
        // Monitor does not decide which way this stream runs.
        *pw::keys::MEDIA_CATEGORY => "Monitor",
        *pw::keys::MEDIA_ROLE => "monitor",
        "stream.monitor" => "true",
        // No hardware behind it, which is what the lists that separate
        // devices from plumbing read.
        "node.virtual" => "true",
        *pw::keys::APP_ID => crate::OUR_APP_ID,
        *pw::keys::APP_NAME => "BigSound",
        *pw::keys::NODE_NAME => "bigsound.meter",
        // Never the reason a device stays awake or a graph keeps running.
        "node.passive" => "true",
        "stream.dont-remix" => "true",
        // That node or none, as pavucontrol's peak streams ask for it
        // (`PA_STREAM_DONT_MOVE`). Without these WirePlumber moves the tap
        // to the default output when its node goes, and turns a tap on the
        // default output into one following the default; either way the
        // level of another output arrives under this node.
        "node.dont-fallback" => "true",
        "node.dont-reconnect" => "true",
        // **By name, not by id.** `target.object` is matched against
        // `node.name` or `object.serial`, and a registry id is neither: the
        // tap opened, reported no error, and sat suspended for ever because
        // nothing linked it. Measured: the node was there and the level
        // never moved.
        *pw::keys::TARGET_OBJECT => target,
    };
    if of_a_sink {
        // The sink's own output rather than something playing into it.
        props.insert("stream.capture.sink", "true");
    }
    props
}

/// The one format a tap accepts: 32-bit float, so the peak is a comparison.
fn f32_format() -> Result<Vec<u8>, pw::Error> {
    let mut audio = spa::param::audio::AudioInfoRaw::new();
    audio.set_format(spa::param::audio::AudioFormat::F32LE);
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: audio.into(),
    };
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|_| pw::Error::CreationFailed)?
    .0
    .into_inner();
    Ok(bytes)
}

/// The loudest sample in a buffer of 32-bit floats.
///
/// Bytes rather than samples because that is what the buffer is; a tail that is
/// not a whole sample is ignored rather than read past.
fn loudest(bytes: &[u8]) -> f32 {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]).abs())
        .fold(0.0_f32, f32::max)
}

/// The taps a connection is holding, by the node each one watches.
#[derive(Default)]
pub(crate) struct Meters {
    open: RefCell<Vec<(GlobalId, Rc<Meter>)>>,
}

impl Meters {
    /// Keep exactly these nodes metered: open what is missing, drop what is not
    /// wanted any more.
    ///
    /// One call per change rather than an add and a remove, because the caller's
    /// question is always "these rows are on screen" and computing the
    /// difference here is what stops a row's tap from being torn down and
    /// rebuilt on every reading.
    pub(crate) fn keep(
        &self,
        core: &pw::core::CoreRc,
        graph: &crate::Graph,
        wanted: &[(GlobalId, bool)],
        levels: &flume::Sender<crate::AudioEvent>,
    ) {
        let mut open = self.open.borrow_mut();
        open.retain(|(node, _)| wanted.iter().any(|(id, _)| id == node));
        for (node, of_a_sink) in wanted {
            if open.iter().any(|(id, _)| id == node) {
                continue;
            }
            // **The serial first, and the name only when there is none.**
            // `target.object` matches either, and a programme's `node.name` is
            // usually its binary: two of the same browser's streams carry the
            // same one, so two taps asked for by name both attach to whichever
            // node the server found first and both report it. The serial is
            // unique for the node's lifetime, which is exactly as long as the tap
            // lives. Untargetable is a tap that would sit suspended for ever, so
            // a node with neither is skipped.
            let Some(target) = graph.node(*node).and_then(|node| {
                node.serial.map_or_else(
                    || Some(node.name.clone()).filter(|name| !name.is_empty()),
                    |serial| Some(serial.to_string()),
                )
            }) else {
                continue;
            };
            match Meter::open(core, *node, &target, *of_a_sink, levels.clone()) {
                Ok(meter) => open.push((*node, Rc::new(meter))),
                Err(error) => log::info!("audio: no meter for {target}: {error}"),
            }
        }
    }

    /// Stop metering everything. The connection going away, or the last card
    /// closing.
    pub(crate) fn clear(&self) {
        self.open.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::loudest;

    /// The peak is the loudest sample either side of zero, and silence is zero
    /// rather than an absence.
    #[test]
    fn peak_is_loudest_sample() {
        let mut bytes = Vec::new();
        for sample in [0.1_f32, -0.8, 0.3] {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        assert!((loudest(&bytes) - 0.8).abs() < f32::EPSILON);
        assert!((loudest(&[]) - 0.0).abs() < f32::EPSILON);
    }

    /// A buffer that ends mid-sample is read up to the last whole one rather
    /// than past the end of it.
    #[test]
    fn trailing_partial_sample_is_skipped() {
        let mut bytes = 0.5_f32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0xFF, 0xFF]);
        assert!((loudest(&bytes) - 0.5).abs() < f32::EPSILON);
    }
}
