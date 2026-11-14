//! LADSPA wrapper for BigCross: stereo plugin (2 in / 2 out).
//!
//! WirePlumber's `processing.lua` loads it into the converter of each output
//! device as a node of the `bigsound.filter-graph` section of
//! `configs/wireplumber/80-bigsound.conf.in`. The C-ABI scaffolding lives
//! in `ladspa-wrapper`.

use big_cross::{CrossfeedParams, CrossfeedProcessor};
use ladspa_wrapper::{
    c_ulong, c_void, Descriptor, Plugin, Port, PortTable, Ports, LADSPA_HINT_DEFAULT_LOW,
    LADSPA_HINT_DEFAULT_MIDDLE,
};

const PORT_AMOUNT: usize = 0;
const PORT_CUTOFF: usize = 1;
const PORT_DELAY: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_COUNT: usize = 7;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    // Default 0: off; speakers don't need it.
    Port::control(c"amount", 0.0, 1.0, LADSPA_HINT_DEFAULT_LOW),
    // Default 700.
    Port::control(c"cutoff_hz", 400.0, 1500.0, LADSPA_HINT_DEFAULT_MIDDLE),
    // Default low (75); the graph config sets 53.
    Port::control(c"delay_us", 0.0, 300.0, LADSPA_HINT_DEFAULT_LOW),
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
        let amount = unsafe { ports.control(PORT_AMOUNT, 0.0) };
        let cutoff = unsafe { ports.control(PORT_CUTOFF, 700.0) };
        let delay = unsafe { ports.control(PORT_DELAY, 53.0) };

        let params = CrossfeedParams {
            amount: amount.clamp(0.0, 1.0),
            cutoff_hz: cutoff.clamp(400.0, 1500.0),
            delay_us: delay.clamp(0.0, 300.0),
            bypass: false,
        };

        if params != self.last_params {
            self.processor.set_params(params);
            self.last_params = params;
        }
        if reset {
            self.processor.reset();
        }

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
        unsafe {
            ports.copy(PORT_AUDIO_IN_L, PORT_AUDIO_OUT_L, n, 1.0);
            ports.copy(PORT_AUDIO_IN_R, PORT_AUDIO_OUT_R, n, 1.0);
        }
    }
}

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
