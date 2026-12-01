//! LADSPA wrapper for BigEq: stereo plugin (2 in / 2 out), six gains; and,
//! as the library's second label, the per-channel correction of
//! [`correction`].
//!
//! WirePlumber's `processing.lua` loads it into the converter of each output
//! device as a node of the `bigsound.filter-graph` section of
//! `configs/wireplumber/80-bigsound.conf.in`. The C-ABI scaffolding lives
//! in `ladspa-wrapper`.

use big_eq::{BANDS, EqProcessor, GAIN_DB};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports, c_ulong, c_void};
use std::ffi::CStr;

mod correction;

// Ports 0..BANDS are the band gains, low to high.
const PORT_AUDIO_IN_L: usize = BANDS;
const PORT_AUDIO_IN_R: usize = BANDS + 1;
const PORT_AUDIO_OUT_L: usize = BANDS + 2;
const PORT_AUDIO_OUT_R: usize = BANDS + 3;
const PORT_COUNT: usize = BANDS + 4;

/// A band gain in dB.
const fn gain(name: &'static CStr) -> Port {
    Port::control(name, GAIN_DB.min, GAIN_DB.max, GAIN_DB.default)
}

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    gain(c"low"),
    gain(c"300"),
    gain(c"1k"),
    gain(c"3k"),
    gain(c"6k"),
    gain(c"high"),
    Port::audio_input(c"Input_L"),
    Port::audio_input(c"Input_R"),
    Port::audio_output(c"Output_L"),
    Port::audio_output(c"Output_R"),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7782,
    c"big_eq",
    c"BigEq - six-band equalizer",
    &PORTS,
);

struct Instance {
    processor: EqProcessor,
    last_gains: [f32; BANDS],
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        Self {
            processor: EqProcessor::new(sample_rate, [GAIN_DB.default as f32; BANDS]),
            last_gains: [GAIN_DB.default as f32; BANDS],
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // The equalizer clamps the gains to their range.
        let mut gains = [0.0; BANDS];
        for (band, gain) in gains.iter_mut().enumerate() {
            // SAFETY: the host keeps the control ports live through `run`.
            *gain = unsafe { ports.control(band, GAIN_DB.default as f32) };
        }
        if gains != self.last_gains {
            self.processor.set_gains(gains);
            self.last_gains = gains;
        }
        if reset {
            self.processor.reset();
        }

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

    unsafe fn pass_through(ports: &Ports<PORT_COUNT>, n: usize) {
        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe {
            ports.copy(
                [PORT_AUDIO_IN_L, PORT_AUDIO_IN_R],
                [PORT_AUDIO_OUT_L, PORT_AUDIO_OUT_R],
                n,
                [1.0, 1.0],
            );
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    // SAFETY: every descriptor listed is a static of this crate.
    unsafe { ladspa_wrapper::descriptor_or_null(index, &[&DESCRIPTOR, &correction::DESCRIPTOR]) }
}
