//! LADSPA wrapper for BigDeEsser: mono plugin (1 in / 1 out), the
//! threshold and ratio of the sibilant band. It adds no latency.
//!
//! WirePlumber's `processing.lua` loads it into each microphone's graph of
//! the `bigsound.capture-graphs` section of
//! `configs/wireplumber/80-bigsound.conf.in`, after the equalizer.

use big_deesser::{DeEsser, RATIO, THRESHOLD_DB};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports, c_ulong, c_void};

const PORT_THRESHOLD_DB: usize = 0;
const PORT_RATIO: usize = 1;
const PORT_AUDIO_IN: usize = 2;
const PORT_AUDIO_OUT: usize = 3;
const PORT_COUNT: usize = 4;

static PORTS: PortTable<PORT_COUNT> = PortTable::new([
    Port::control(
        c"threshold_db",
        THRESHOLD_DB.min,
        THRESHOLD_DB.max,
        THRESHOLD_DB.default,
    ),
    Port::control(c"ratio", RATIO.min, RATIO.max, RATIO.default),
    Port::audio_input(c"Input"),
    Port::audio_output(c"Output"),
]);

static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7783,
    c"big_deesser",
    c"BigDeEsser - split-band de-esser",
    &PORTS,
);

struct Instance {
    processor: DeEsser,
    last_controls: (f32, f32),
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        Self {
            processor: DeEsser::new(sample_rate),
            last_controls: (THRESHOLD_DB.default as f32, RATIO.default as f32),
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // The de-esser clamps the controls to their ranges.
        // SAFETY: the host keeps the control ports live through `run`.
        let controls = unsafe {
            (
                ports.control(PORT_THRESHOLD_DB, THRESHOLD_DB.default as f32),
                ports.control(PORT_RATIO, RATIO.default as f32),
            )
        };
        if controls != self.last_controls {
            self.processor.set(controls.0, controls.1);
            self.last_controls = controls;
        }
        if reset {
            self.processor.reset();
        }
        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe {
            ports.process([PORT_AUDIO_IN], [PORT_AUDIO_OUT], n, |[x]| {
                *x = self.processor.process(*x);
            });
        }
    }

    unsafe fn pass_through(ports: &Ports<PORT_COUNT>, n: usize) {
        // SAFETY: the host keeps the audio ports live for `n` samples through `run`.
        unsafe { ports.copy([PORT_AUDIO_IN], [PORT_AUDIO_OUT], n, [1.0]) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    // SAFETY: every descriptor listed is a static of this crate.
    unsafe { ladspa_wrapper::descriptor_or_null(index, &[&DESCRIPTOR]) }
}
