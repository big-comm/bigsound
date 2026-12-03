//! The `big_correction` label: one channel of a headphone or hearing
//! correction (see `big_eq::correction`), mono in and out. The graph runs
//! one instance per channel, `correction_l` and `correction_r`.

use big_eq::correction::{
    BAND_PORTS, BANDS, Band, CorrectionProcessor, FREQ_HZ, GAIN_DB, KIND, Kind, PREAMP_DB,
    PREAMP_PORT, Q,
};
use ladspa_wrapper::{Descriptor, Plugin, Port, PortTable, Ports};
use std::ffi::CStr;

// Port 0 is the preamp; band `b` holds ports 1 + 4b to 4 + 4b: kind,
// frequency, Q and gain.
const PORT_PREAMP: usize = 0;
const PORT_AUDIO_IN: usize = 1 + 4 * BANDS;
const PORT_AUDIO_OUT: usize = PORT_AUDIO_IN + 1;
const PORT_COUNT: usize = PORT_AUDIO_IN + 2;

/// The ports of one band, named as [`BAND_PORTS`] names them.
const fn band(names: [&'static CStr; 4]) -> [Port; 4] {
    [
        Port::control(names[0], KIND.min, KIND.max, KIND.default),
        Port::control(names[1], FREQ_HZ.min, FREQ_HZ.max, FREQ_HZ.default),
        Port::control(names[2], Q.min, Q.max, Q.default),
        Port::control(names[3], GAIN_DB.min, GAIN_DB.max, GAIN_DB.default),
    ]
}

const fn port_list() -> [Port; PORT_COUNT] {
    let mut ports = [Port::audio_input(c"Input"); PORT_COUNT];
    ports[PORT_PREAMP] =
        Port::control(PREAMP_PORT, PREAMP_DB.min, PREAMP_DB.max, PREAMP_DB.default);
    let mut index = 0;
    while index < BANDS {
        let fields = band(BAND_PORTS[index]);
        let mut field = 0;
        while field < 4 {
            ports[1 + 4 * index + field] = fields[field];
            field += 1;
        }
        index += 1;
    }
    ports[PORT_AUDIO_OUT] = Port::audio_output(c"Output");
    ports
}

static PORTS: PortTable<PORT_COUNT> = PortTable::new(port_list());

pub static DESCRIPTOR: Descriptor = ladspa_wrapper::descriptor::<Instance, PORT_COUNT>(
    7784,
    c"big_correction",
    c"BigSound correction - preamp and 16 parametric bands, one channel",
    &PORTS,
);

/// The preamp and every band's four controls, as the ports hold them.
type Controls = [f32; 1 + 4 * BANDS];

struct Instance {
    processor: CorrectionProcessor,
    last: Controls,
}

fn defaults() -> Controls {
    let mut controls = [0.0; 1 + 4 * BANDS];
    controls[PORT_PREAMP] = PREAMP_DB.default as f32;
    for fields in controls[1..].as_chunks_mut::<4>().0 {
        fields.copy_from_slice(&[
            KIND.default as f32,
            FREQ_HZ.default as f32,
            Q.default as f32,
            GAIN_DB.default as f32,
        ]);
    }
    controls
}

impl Plugin<PORT_COUNT> for Instance {
    fn new(sample_rate: f32) -> Self {
        Self {
            processor: CorrectionProcessor::new(sample_rate),
            last: defaults(),
        }
    }

    unsafe fn run(&mut self, ports: &Ports<PORT_COUNT>, n: usize, reset: bool) {
        // The processor clamps every value to its range.
        let mut controls = defaults();
        for (port, value) in controls.iter_mut().enumerate() {
            // SAFETY: the host keeps the control ports live through `run`.
            *value = unsafe { ports.control(port, *value) };
        }
        if controls != self.last {
            let mut bands = [Band::OFF; BANDS];
            for (band, fields) in bands.iter_mut().zip(controls[1..].as_chunks::<4>().0) {
                *band = Band {
                    kind: Kind::from_control(fields[0]),
                    freq_hz: fields[1],
                    q: fields[2],
                    gain_db: fields[3],
                };
            }
            self.processor.set(controls[PORT_PREAMP], &bands);
            self.last = controls;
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
