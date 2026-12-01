//! LADSPA wrapper for BigCross: stereo plugin (2 in / 2 out).
//!
//! WirePlumber's `processing.lua` loads it into the converter of each output
//! device as a node of the `bigsound.filter-graph` section of
//! `configs/wireplumber/80-bigsound.conf.in`. The C-ABI scaffolding lives
//! in `ladspa-wrapper`.

use big_cross::{AMOUNT, CUTOFF_HZ, CrossfeedParams, CrossfeedProcessor, DELAY_US};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports, c_ulong, c_void};

const PORT_AMOUNT: usize = 0;
const PORT_CUTOFF: usize = 1;
const PORT_DELAY: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_COUNT: usize = 7;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(c"amount", AMOUNT.min, AMOUNT.max, AMOUNT.default),
    Port::control(
        c"cutoff_hz",
        CUTOFF_HZ.min,
        CUTOFF_HZ.max,
        CUTOFF_HZ.default,
    ),
    Port::control(c"delay_us", DELAY_US.min, DELAY_US.max, DELAY_US.default),
    Port::audio_input(c"Input_L"),
    Port::audio_input(c"Input_R"),
    Port::audio_output(c"Output_L"),
    Port::audio_output(c"Output_R"),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7781,
    c"big_cross",
    c"BigCross - stereo crossfeed (Bauer)",
    &PORTS,
);

struct Instance {
    processor: CrossfeedProcessor,
    last_params: CrossfeedParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = CrossfeedParams::default();
        Self {
            processor: CrossfeedProcessor::new(sample_rate, params),
            last_params: params,
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // The processor clamps the controls to their ranges.
        // SAFETY: the host keeps the control ports live through `run`.
        let params = unsafe {
            CrossfeedParams {
                amount: ports.control(PORT_AMOUNT, AMOUNT.default as f32),
                cutoff_hz: ports.control(PORT_CUTOFF, CUTOFF_HZ.default as f32),
                delay_us: ports.control(PORT_DELAY, DELAY_US.default as f32),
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
    unsafe { ladspa_wrapper::descriptor_or_null(index, &[&DESCRIPTOR]) }
}
