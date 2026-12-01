//! LADSPA wrapper around the BigBass DSP. It produces a `cdylib` whose
//! `ladspa_descriptor` symbol a PipeWire filter graph loads to
//! place BigBass into the system-wide audio path.
//!
//! The C-ABI scaffolding lives in `ladspa-wrapper`.

use big_bass::{
    BassEnhancer, BassEnhancerParams, CUT_DRY_LOWS, DRIVE, LOUDNESS_DB, MIX, TARGET_FREQ,
};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports, c_ulong, c_void};

// Port layout

const PORT_TARGET_FREQ: usize = 0;
const PORT_DRIVE: usize = 1;
const PORT_MIX: usize = 2;
const PORT_CUT_DRY: usize = 3;
const PORT_LOUDNESS: usize = 4;
const PORT_AUDIO_IN_L: usize = 5;
const PORT_AUDIO_IN_R: usize = 6;
const PORT_AUDIO_OUT_L: usize = 7;
const PORT_AUDIO_OUT_R: usize = 8;
const PORT_COUNT: usize = 9;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(
        c"target_freq",
        TARGET_FREQ.min,
        TARGET_FREQ.max,
        TARGET_FREQ.default,
    ),
    Port::control(c"drive", DRIVE.min, DRIVE.max, DRIVE.default),
    Port::control(c"mix", MIX.min, MIX.max, MIX.default),
    Port::toggle(c"cut_dry_lows", CUT_DRY_LOWS.default),
    Port::control(
        c"loudness_db",
        LOUDNESS_DB.min,
        LOUDNESS_DB.max,
        LOUDNESS_DB.default,
    ),
    Port::audio_input(c"Input_L"),
    Port::audio_input(c"Input_R"),
    Port::audio_output(c"Output_L"),
    Port::audio_output(c"Output_R"),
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
    /// Both channels in one: each operation runs on the two at once.
    enhancer: BassEnhancer<2>,
    last_params: BassEnhancerParams,
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = BassEnhancerParams::default();
        Self {
            enhancer: BassEnhancer::new(sample_rate, params),
            last_params: params,
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // Snapshot control values; PipeWire only updates them between
        // blocks. The enhancer clamps them to their ranges.
        // SAFETY: the host keeps the control ports live through `run`.
        let params = unsafe {
            BassEnhancerParams {
                target_freq: ports.control(PORT_TARGET_FREQ, TARGET_FREQ.default as f32),
                drive: ports.control(PORT_DRIVE, DRIVE.default as f32),
                mix: ports.control(PORT_MIX, MIX.default as f32),
                cut_dry_lows: if ports.switch(PORT_CUT_DRY, CUT_DRY_LOWS.default > 0.5) {
                    1.0
                } else {
                    0.0
                },
                loudness_db: ports.control(PORT_LOUDNESS, LOUDNESS_DB.default as f32),
                bypass: false,
            }
        };

        if params != self.last_params {
            self.enhancer.set_params(params);
            self.last_params = params;
        }
        if reset {
            self.enhancer.reset();
        }

        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe {
            ports.process(
                [PORT_AUDIO_IN_L, PORT_AUDIO_IN_R],
                [PORT_AUDIO_OUT_L, PORT_AUDIO_OUT_R],
                n,
                |frame| self.enhancer.process_frame(frame),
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

// Entry point

#[unsafe(no_mangle)]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    // SAFETY: every descriptor listed is a static of this crate.
    unsafe { ladspa_wrapper::descriptor_or_null(index, &[&DESCRIPTOR]) }
}
