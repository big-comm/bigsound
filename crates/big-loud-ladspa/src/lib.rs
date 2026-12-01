//! LADSPA wrapper for BigLoud: stereo plugin (2 in / 2 out) so the
//! compressor can detect stereo-linked peaks and preserve the image. The
//! `latency` output port reports the limiter lookahead delay in samples;
//! `volume_l`/`volume_r` take the sink volume ahead of the limiter;
//! `release_ms` sets the limiter release; `limiter` off leaves the peaks
//! as they are.

use big_loud::{
    AMOUNT, CEILING_DB, LIMITER, LoudnessParams, LoudnessProcessor, MIX, RELEASE_MS, VOLUME,
};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports, c_ulong, c_void};

// Port layout

const PORT_AMOUNT: usize = 0;
const PORT_CEILING_DB: usize = 1;
const PORT_MIX: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_LATENCY: usize = 7;
const PORT_VOLUME_L: usize = 8;
const PORT_VOLUME_R: usize = 9;
const PORT_RELEASE_MS: usize = 10;
const PORT_LIMITER: usize = 11;
const PORT_COUNT: usize = 12;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(c"amount", AMOUNT.min, AMOUNT.max, AMOUNT.default),
    Port::control(
        c"ceiling_db",
        CEILING_DB.min,
        CEILING_DB.max,
        CEILING_DB.default,
    ),
    Port::control(c"mix", MIX.min, MIX.max, MIX.default),
    Port::audio_input(c"Input_L"),
    Port::audio_input(c"Input_R"),
    Port::audio_output(c"Output_L"),
    Port::audio_output(c"Output_R"),
    // Samples of delay.
    Port::control_output(c"latency"),
    // Linear sink volume.
    Port::control(c"volume_l", VOLUME.min, VOLUME.max, VOLUME.default),
    Port::control(c"volume_r", VOLUME.min, VOLUME.max, VOLUME.default),
    Port::control(
        c"release_ms",
        RELEASE_MS.min,
        RELEASE_MS.max,
        RELEASE_MS.default,
    ),
    Port::toggle(c"limiter", LIMITER.default),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7778,
    c"big_loud",
    c"BigLoud - loudness shaping (compressor + limiter)",
    &PORTS,
);

/// Linear sink volume per channel, within [`VOLUME`].
///
/// # Safety
/// The volume ports are null or live host buffers from `connect_port`.
unsafe fn volumes(ports: &Ports<PORT_COUNT>) -> (f32, f32) {
    // SAFETY: the host keeps the control ports live through `run`.
    let volume = |port| VOLUME.sanitize(unsafe { ports.control(port, VOLUME.default as f32) });
    (volume(PORT_VOLUME_L), volume(PORT_VOLUME_R))
}

/// # Safety
/// The latency port is null or a live host buffer from `connect_port`.
unsafe fn report_latency(ports: &Ports<PORT_COUNT>, samples: usize) {
    let port = ports.0[PORT_LATENCY];
    if !port.is_null() {
        // SAFETY: a connected port stays a live host buffer until it is connected again.
        unsafe { *port = samples as f32 };
    }
}

// Per-instance state

struct Instance {
    processor: LoudnessProcessor,
    last_params: LoudnessParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = LoudnessParams::default();
        Self {
            processor: LoudnessProcessor::new(sample_rate, params),
            last_params: params,
        }
    }

    fn activate(&mut self, ports: &Ports<PORT_COUNT>) {
        // SAFETY: the host keeps connected ports live from `connect_port` on.
        unsafe { report_latency(ports, self.processor.latency()) };
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // The processor clamps the controls to their ranges.
        // SAFETY: the host keeps the control ports live through `run`.
        let params = unsafe {
            LoudnessParams {
                amount: ports.control(PORT_AMOUNT, AMOUNT.default as f32),
                ceiling_db: ports.control(PORT_CEILING_DB, CEILING_DB.default as f32),
                mix: ports.control(PORT_MIX, MIX.default as f32),
                release_ms: ports.control(PORT_RELEASE_MS, RELEASE_MS.default as f32),
                limiter: ports.switch(PORT_LIMITER, LIMITER.default > 0.5),
                bypass: false,
            }
        };
        // SAFETY: the host keeps the control ports live through `run`.
        let (volume_l, volume_r) = unsafe { volumes(ports) };

        if params != self.last_params {
            self.processor.set_params(params);
            self.last_params = params;
        }
        self.processor.set_volume(volume_l, volume_r);
        if reset {
            self.processor.reset();
        }
        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe { report_latency(ports, self.processor.latency()) };

        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe {
            ports.process(
                [PORT_AUDIO_IN_L, PORT_AUDIO_IN_R],
                [PORT_AUDIO_OUT_L, PORT_AUDIO_OUT_R],
                n,
                |[l, r]| (*l, *r) = self.processor.process_stereo(*l, *r),
            );
        }
    }

    /// Keeps the sink volume, which reaches the chain only through these
    /// ports, and reports no latency: the copy has none.
    unsafe fn pass_through(ports: &Ports<PORT_COUNT>, n: usize) {
        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe {
            let (volume_l, volume_r) = volumes(ports);
            report_latency(ports, 0);
            ports.copy(
                [PORT_AUDIO_IN_L, PORT_AUDIO_IN_R],
                [PORT_AUDIO_OUT_L, PORT_AUDIO_OUT_R],
                n,
                [volume_l, volume_r],
            );
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    // SAFETY: every descriptor listed is a static of this crate.
    unsafe { ladspa_wrapper::descriptor_or_null(index, &[&DESCRIPTOR]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_through_keeps_volume() {
        let mut left = [0.5_f32, -0.25];
        let mut right = [0.5_f32, -0.25];
        let mut volume_l = 2.0_f32;
        let mut volume_r = 9.0_f32;
        let mut latency = 1.0_f32;
        // In place, as a host does: one pointer per buffer, taken once.
        let (left_ptr, right_ptr) = (left.as_mut_ptr(), right.as_mut_ptr());
        let mut ports = Ports::default();
        for (port, data) in [
            (PORT_AUDIO_IN_L, left_ptr),
            (PORT_AUDIO_OUT_L, left_ptr),
            (PORT_AUDIO_IN_R, right_ptr),
            (PORT_AUDIO_OUT_R, right_ptr),
            (PORT_VOLUME_L, &mut volume_l),
            (PORT_VOLUME_R, &mut volume_r),
            (PORT_LATENCY, &mut latency),
        ] {
            ports.connect(port, data);
        }
        // SAFETY: the test owns every connected buffer, two samples long, live through the call.
        unsafe { Instance::pass_through(&ports, 2) };
        assert_eq!(left, [1.0, -0.5]);
        assert_eq!(right, [2.0, -1.0], "volume above 4 is clamped");
        assert_eq!(latency, 0.0);
    }
}
