//! LADSPA wrapper for BigEq: stereo plugin (2 in / 2 out), six gains.

#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use big_eq::{EqProcessor, BANDS, MAX_GAIN_DB};
use ladspa_wrapper::{
    c_char, c_ulong, c_void, CCharPtrArray, Descriptor, Plugin, PortRangeHint, Ports,
    LADSPA_HINT_BOUNDED_ABOVE, LADSPA_HINT_BOUNDED_BELOW, LADSPA_HINT_DEFAULT_0, LADSPA_PORT_AUDIO,
    LADSPA_PORT_CONTROL, LADSPA_PORT_INPUT, LADSPA_PORT_OUTPUT, LADSPA_PROPERTY_HARD_RT_CAPABLE,
    NO_HINT,
};

// Ports 0..BANDS are the band gains, low to high.
const PORT_AUDIO_IN_L: usize = BANDS;
const PORT_AUDIO_IN_R: usize = BANDS + 1;
const PORT_AUDIO_OUT_L: usize = BANDS + 2;
const PORT_AUDIO_OUT_R: usize = BANDS + 3;
const PORT_COUNT: usize = BANDS + 4;

const GAIN: i32 = LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL;

static PORT_DESCRIPTORS: [i32; PORT_COUNT] = [
    GAIN,
    GAIN,
    GAIN,
    GAIN,
    GAIN,
    GAIN,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
];

static PORT_NAME_LOW: &[u8] = b"low\0";
static PORT_NAME_300: &[u8] = b"300\0";
static PORT_NAME_1K: &[u8] = b"1k\0";
static PORT_NAME_3K: &[u8] = b"3k\0";
static PORT_NAME_6K: &[u8] = b"6k\0";
static PORT_NAME_HIGH: &[u8] = b"high\0";
static PORT_NAME_INPUT_L: &[u8] = b"Input_L\0";
static PORT_NAME_INPUT_R: &[u8] = b"Input_R\0";
static PORT_NAME_OUTPUT_L: &[u8] = b"Output_L\0";
static PORT_NAME_OUTPUT_R: &[u8] = b"Output_R\0";

static PORT_NAMES: CCharPtrArray<PORT_COUNT> = CCharPtrArray([
    PORT_NAME_LOW.as_ptr() as *const c_char,
    PORT_NAME_300.as_ptr() as *const c_char,
    PORT_NAME_1K.as_ptr() as *const c_char,
    PORT_NAME_3K.as_ptr() as *const c_char,
    PORT_NAME_6K.as_ptr() as *const c_char,
    PORT_NAME_HIGH.as_ptr() as *const c_char,
    PORT_NAME_INPUT_L.as_ptr() as *const c_char,
    PORT_NAME_INPUT_R.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT_L.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT_R.as_ptr() as *const c_char,
]);

/// Band gain in dB: ±12, default 0.
const GAIN_HINT: PortRangeHint = PortRangeHint {
    hint_descriptor: LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_DEFAULT_0,
    lower_bound: -MAX_GAIN_DB,
    upper_bound: MAX_GAIN_DB,
};

static PORT_HINTS: [PortRangeHint; PORT_COUNT] = [
    GAIN_HINT, GAIN_HINT, GAIN_HINT, GAIN_HINT, GAIN_HINT, GAIN_HINT, NO_HINT, NO_HINT, NO_HINT,
    NO_HINT,
];

static LABEL: &[u8] = b"big_eq\0";
static NAME: &[u8] = b"BigEq - six-band equalizer\0";
static MAKER: &[u8] = b"BigCommunity / Leonardo Athayde\0";
static COPYRIGHT: &[u8] = b"GPL-3.0-or-later\0";
const UNIQUE_ID: c_ulong = 7782;

static DESCRIPTOR: Descriptor = Descriptor {
    unique_id: UNIQUE_ID,
    label: LABEL.as_ptr() as *const c_char,
    properties: LADSPA_PROPERTY_HARD_RT_CAPABLE,
    name: NAME.as_ptr() as *const c_char,
    maker: MAKER.as_ptr() as *const c_char,
    copyright: COPYRIGHT.as_ptr() as *const c_char,
    port_count: PORT_COUNT as c_ulong,
    port_descriptors: PORT_DESCRIPTORS.as_ptr(),
    port_names: PORT_NAMES.0.as_ptr(),
    port_range_hints: PORT_HINTS.as_ptr(),
    impl_data: std::ptr::null_mut(),
    instantiate: Some(ladspa_wrapper::instantiate::<Instance>),
    connect_port: Some(ladspa_wrapper::connect_port::<Instance>),
    activate: Some(ladspa_wrapper::activate::<Instance>),
    run: Some(ladspa_wrapper::run::<Instance>),
    run_adding: None,
    set_run_adding_gain: None,
    deactivate: None,
    cleanup: Some(ladspa_wrapper::cleanup::<Instance>),
};

struct Instance {
    processor: EqProcessor,
    last_gains: [f32; BANDS],
    /// Set by activate(): the next run() lands the gains on their values.
    pending_reset: bool,
    ports: Ports<PORT_COUNT>,
}

impl Plugin for Instance {
    fn new(sample_rate: f32) -> Self {
        Self {
            processor: EqProcessor::new(sample_rate, [0.0; BANDS]),
            last_gains: [0.0; BANDS],
            pending_reset: true,
            ports: Ports::default(),
        }
    }

    fn connect_port(&mut self, port: usize, data: *mut f32) {
        self.ports.connect(port, data);
    }

    fn activate(&mut self) {
        self.pending_reset = true;
    }

    unsafe fn run(&mut self, n: usize) {
        let mut gains = [0.0; BANDS];
        for (band, gain) in gains.iter_mut().enumerate() {
            *gain = unsafe { self.ports.control(band, 0.0) }.clamp(-MAX_GAIN_DB, MAX_GAIN_DB);
        }
        if gains != self.last_gains {
            self.processor.set_gains(gains);
            self.last_gains = gains;
        }
        if self.pending_reset {
            self.processor.reset();
            self.pending_reset = false;
        }

        unsafe {
            self.ports.process(
                [PORT_AUDIO_IN_L, PORT_AUDIO_IN_R],
                [PORT_AUDIO_OUT_L, PORT_AUDIO_OUT_R],
                n,
                |[l, r]| (*l, *r) = self.processor.process_stereo(*l, *r),
            );
        }
    }

    unsafe fn pass_through(&self, n: usize) {
        unsafe {
            self.ports.copy(PORT_AUDIO_IN_L, PORT_AUDIO_OUT_L, n, 1.0);
            self.ports.copy(PORT_AUDIO_IN_R, PORT_AUDIO_OUT_R, n, 1.0);
        }
    }
}

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
