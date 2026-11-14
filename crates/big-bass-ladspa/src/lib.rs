//! LADSPA wrapper around the BigBass DSP. It produces a `cdylib` whose
//! `ladspa_descriptor` symbol a PipeWire filter graph loads to
//! place BigBass into the system-wide audio path.
//!
//! The C-ABI scaffolding lives in `ladspa-wrapper`.

use big_bass::{BassEnhancer, BassEnhancerParams};
use ladspa_wrapper::{
    c_ulong, c_void, Descriptor, Plugin, Port, PortTable, Ports, LADSPA_HINT_DEFAULT_0,
    LADSPA_HINT_DEFAULT_HIGH, LADSPA_HINT_DEFAULT_LOW, LADSPA_HINT_DEFAULT_MIDDLE,
    LADSPA_HINT_TOGGLED,
};

// Port layout

const PORT_TARGET_FREQ: usize = 0;
const PORT_DRIVE: usize = 1;
const PORT_MIX: usize = 2;
const PORT_CUT_DRY: usize = 3;
const PORT_LOUDNESS: usize = 4;
const PORT_AUDIO_IN: usize = 5;
const PORT_AUDIO_OUT: usize = 6;
const PORT_COUNT: usize = 7;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(c"target_freq", 40.0, 300.0, LADSPA_HINT_DEFAULT_LOW),
    Port::control(c"drive", 0.0, 1.0, LADSPA_HINT_DEFAULT_MIDDLE),
    Port::control(c"mix", 0.0, 1.0, LADSPA_HINT_DEFAULT_MIDDLE),
    Port::control(
        c"cut_dry_lows",
        0.0,
        1.0,
        LADSPA_HINT_TOGGLED | LADSPA_HINT_DEFAULT_0,
    ),
    Port::control(c"loudness_db", -12.0, 12.0, LADSPA_HINT_DEFAULT_HIGH),
    Port::audio_input(c"Input"),
    Port::audio_output(c"Output"),
]);

// UniqueID 7000-9999 is the LADSPA "experimental/personal" range, so it
// cannot collide with a published plugin.
static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7777,
    c"big_bass",
    c"BigBass - psychoacoustic bass enhancement",
    &PORTS,
);

// Per-instance state

struct Instance {
    enhancer: BassEnhancer,
    last_params: BassEnhancerParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = BassEnhancerParams::default();
        Self {
            enhancer: BassEnhancer::new(1, sample_rate, params),
            last_params: params,
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // Snapshot control values; PipeWire only updates them between blocks.
        let target = unsafe { ports.control(PORT_TARGET_FREQ, 100.0) };
        let drive = unsafe { ports.control(PORT_DRIVE, 0.6) };
        let mix = unsafe { ports.control(PORT_MIX, 0.5) };
        let cut = unsafe { ports.control(PORT_CUT_DRY, 0.0) };
        let loudness = unsafe { ports.control(PORT_LOUDNESS, 4.0) };

        let params = BassEnhancerParams {
            target_freq: target.clamp(40.0, 300.0),
            drive: drive.clamp(0.0, 1.0),
            mix: mix.clamp(0.0, 1.0),
            cut_dry_lows: cut.clamp(0.0, 1.0),
            loudness_db: loudness.clamp(-12.0, 12.0),
            bypass: false,
        };

        if params != self.last_params {
            self.enhancer.set_params(params);
            self.last_params = params;
        }
        if reset {
            self.enhancer.reset();
        }

        unsafe {
            ports.process([PORT_AUDIO_IN], [PORT_AUDIO_OUT], n, |frame| {
                self.enhancer.process_frame(frame);
            });
        }
    }

    unsafe fn pass_through(ports: &Ports<PORT_COUNT>, n: usize) {
        unsafe { ports.copy(PORT_AUDIO_IN, PORT_AUDIO_OUT, n, 1.0) };
    }
}

// Entry point

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
