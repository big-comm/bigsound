//! LADSPA wrapper for BigClarity: stereo plugin, both channels in one instance.
//!
//! WirePlumber's `processing.lua` loads it into the converter of each output
//! device as a node of the `bigsound.filter-graph` section of
//! `configs/wireplumber/80-bigsound.conf.in`. The C-ABI scaffolding lives
//! in `ladspa-wrapper`.

use big_clarity::{ClarityParams, ClarityProcessor, DRIVE, MIX, TARGET_FREQ};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports, c_ulong, c_void};

const PORT_TARGET_FREQ: usize = 0;
const PORT_DRIVE: usize = 1;
const PORT_MIX: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_COUNT: usize = 7;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(
        c"target_freq",
        TARGET_FREQ.min,
        TARGET_FREQ.max,
        TARGET_FREQ.default,
    ),
    Port::control(c"drive", DRIVE.min, DRIVE.max, DRIVE.default),
    Port::control(c"mix", MIX.min, MIX.max, MIX.default),
    Port::audio_input(c"Input_L"),
    Port::audio_input(c"Input_R"),
    Port::audio_output(c"Output_L"),
    Port::audio_output(c"Output_R"),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7779,
    c"big_clarity",
    c"BigClarity - treble exciter",
    &PORTS,
);

struct Instance {
    /// Both channels in one: each operation runs on the two at once.
    processor: ClarityProcessor<2>,
    last_params: ClarityParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = ClarityParams::default();
        Self {
            processor: ClarityProcessor::new(sample_rate, params),
            last_params: params,
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // The processor clamps the controls to their ranges.
        // SAFETY: the host keeps the control ports live through `run`.
        let params = unsafe {
            ClarityParams {
                target_freq: ports.control(PORT_TARGET_FREQ, TARGET_FREQ.default as f32),
                drive: ports.control(PORT_DRIVE, DRIVE.default as f32),
                mix: ports.control(PORT_MIX, MIX.default as f32),
                bypass: false,
            }
        };

        if params != self.last_params {
            self.processor.set_params(params);
            self.last_params = params;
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
                |frame| self.processor.process_frame(frame),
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
    unsafe { ladspa_wrapper::descriptor_or_null(index, &[&DESCRIPTOR]) }
}
