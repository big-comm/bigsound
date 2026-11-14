//! LADSPA wrapper for BigClarity: mono plugin, one instance per channel.
//!
//! WirePlumber's `processing.lua` loads it into the converter of each output
//! device as a node of the `bigsound.filter-graph` section of
//! `configs/wireplumber/80-bigsound.conf.in`. The C-ABI scaffolding lives
//! in `ladspa-wrapper`.

use big_clarity::{ClarityParams, ClarityProcessor};
use ladspa_wrapper::{
    c_ulong, c_void, Descriptor, Plugin, Port, PortTable, Ports, LADSPA_HINT_DEFAULT_LOW,
    LADSPA_HINT_DEFAULT_MIDDLE,
};

const PORT_TARGET_FREQ: usize = 0;
const PORT_DRIVE: usize = 1;
const PORT_MIX: usize = 2;
const PORT_AUDIO_IN: usize = 3;
const PORT_AUDIO_OUT: usize = 4;
const PORT_COUNT: usize = 5;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(c"target_freq", 1500.0, 8000.0, LADSPA_HINT_DEFAULT_MIDDLE),
    Port::control(c"drive", 0.0, 1.0, LADSPA_HINT_DEFAULT_LOW),
    Port::control(c"mix", 0.0, 1.0, LADSPA_HINT_DEFAULT_LOW),
    Port::audio_input(c"Input"),
    Port::audio_output(c"Output"),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7779,
    c"big_clarity",
    c"BigClarity - treble exciter",
    &PORTS,
);

struct Instance {
    processor: ClarityProcessor,
    last_params: ClarityParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = ClarityParams::default();
        Self {
            processor: ClarityProcessor::new(1, sample_rate, params),
            last_params: params,
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        let target = unsafe { ports.control(PORT_TARGET_FREQ, 3500.0) };
        let drive = unsafe { ports.control(PORT_DRIVE, 0.4) };
        let mix = unsafe { ports.control(PORT_MIX, 0.3) };

        let params = ClarityParams {
            target_freq: target.clamp(1500.0, 8000.0),
            drive: drive.clamp(0.0, 1.0),
            mix: mix.clamp(0.0, 1.0),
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
            ports.process([PORT_AUDIO_IN], [PORT_AUDIO_OUT], n, |frame| {
                self.processor.process_frame(frame);
            });
        }
    }

    unsafe fn pass_through(ports: &Ports<PORT_COUNT>, n: usize) {
        unsafe { ports.copy(PORT_AUDIO_IN, PORT_AUDIO_OUT, n, 1.0) };
    }
}

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
