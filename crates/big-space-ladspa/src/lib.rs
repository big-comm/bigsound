//! LADSPA wrapper for BigSpace: stereo plugin (2 in / 2 out).
//!
//! WirePlumber's `processing.lua` loads it into the converter of each output
//! device as a node of the `bigsound.filter-graph` section of
//! `configs/wireplumber/80-bigsound.conf.in`. The C-ABI scaffolding lives
//! in `ladspa-wrapper`.

use big_space::{SpaceParams, SpaceProcessor};
use ladspa_wrapper::{
    c_ulong, c_void, Descriptor, Plugin, Port, PortTable, Ports, LADSPA_HINT_DEFAULT_LOW,
    LADSPA_HINT_DEFAULT_MAXIMUM, LADSPA_HINT_DEFAULT_MIDDLE,
};

const PORT_WIDTH: usize = 0;
const PORT_BASS_KEEP: usize = 1;
const PORT_MIX: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_COUNT: usize = 7;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    // Default 1.0 from middle.
    Port::control(c"width", 0.0, 2.0, LADSPA_HINT_DEFAULT_MIDDLE),
    // Default low (200).
    Port::control(c"bass_keep_hz", 40.0, 400.0, LADSPA_HINT_DEFAULT_LOW),
    Port::control(c"mix", 0.0, 1.0, LADSPA_HINT_DEFAULT_MAXIMUM),
    Port::audio_input(c"Input_L"),
    Port::audio_input(c"Input_R"),
    Port::audio_output(c"Output_L"),
    Port::audio_output(c"Output_R"),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7780,
    c"big_space",
    c"BigSpace - stereo widening (mid/side)",
    &PORTS,
);

struct Instance {
    processor: SpaceProcessor,
    last_params: SpaceParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = SpaceParams::default();
        Self {
            processor: SpaceProcessor::new(sample_rate, params),
            last_params: params,
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        let width = unsafe { ports.control(PORT_WIDTH, 1.3) };
        let bass_keep = unsafe { ports.control(PORT_BASS_KEEP, 200.0) };
        let mix = unsafe { ports.control(PORT_MIX, 1.0) };

        let params = SpaceParams {
            width: width.clamp(0.0, 2.0),
            bass_keep_hz: bass_keep.clamp(40.0, 400.0),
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
