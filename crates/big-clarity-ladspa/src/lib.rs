//! LADSPA wrapper for BigClarity — mono plugin (one instance per channel).

#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use big_clarity::{ClarityParams, ClarityProcessor};
use ladspa_wrapper::{
    c_char, c_ulong, c_void, copy_audio, read_control, CCharPtrArray, Descriptor, Plugin,
    PortRangeHint, LADSPA_HINT_BOUNDED_ABOVE, LADSPA_HINT_BOUNDED_BELOW, LADSPA_HINT_DEFAULT_LOW,
    LADSPA_HINT_DEFAULT_MIDDLE, LADSPA_PORT_AUDIO, LADSPA_PORT_CONTROL, LADSPA_PORT_INPUT,
    LADSPA_PORT_OUTPUT, LADSPA_PROPERTY_HARD_RT_CAPABLE, NO_HINT,
};

const PORT_TARGET_FREQ: usize = 0;
const PORT_DRIVE: usize = 1;
const PORT_MIX: usize = 2;
const PORT_AUDIO_IN: usize = 3;
const PORT_AUDIO_OUT: usize = 4;
const PORT_COUNT: usize = 5;

static PORT_DESCRIPTORS: [i32; PORT_COUNT] = [
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
];

static PORT_NAME_TARGET_FREQ: &[u8] = b"target_freq\0";
static PORT_NAME_DRIVE: &[u8] = b"drive\0";
static PORT_NAME_MIX: &[u8] = b"mix\0";
static PORT_NAME_INPUT: &[u8] = b"Input\0";
static PORT_NAME_OUTPUT: &[u8] = b"Output\0";

static PORT_NAMES: CCharPtrArray<PORT_COUNT> = CCharPtrArray([
    PORT_NAME_TARGET_FREQ.as_ptr() as *const c_char,
    PORT_NAME_DRIVE.as_ptr() as *const c_char,
    PORT_NAME_MIX.as_ptr() as *const c_char,
    PORT_NAME_INPUT.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT.as_ptr() as *const c_char,
]);

static PORT_HINTS: [PortRangeHint; PORT_COUNT] = [
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_MIDDLE,
        lower_bound: 1500.0,
        upper_bound: 8000.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_LOW,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_LOW,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    NO_HINT,
    NO_HINT,
];

static LABEL: &[u8] = b"big_clarity\0";
static NAME: &[u8] = b"BigClarity - treble exciter\0";
static MAKER: &[u8] = b"BigCommunity / Leonardo Athayde\0";
static COPYRIGHT: &[u8] = b"GPL-3.0-or-later\0";
const UNIQUE_ID: c_ulong = 7779;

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
    processor: ClarityProcessor,
    last_params: ClarityParams,
    /// Set by activate(): the next run() lands the controls on their values.
    pending_reset: bool,
    port_target_freq: *const f32,
    port_drive: *const f32,
    port_mix: *const f32,
    port_audio_in: *const f32,
    port_audio_out: *mut f32,
}

impl Plugin for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = ClarityParams::default();
        Self {
            processor: ClarityProcessor::new(1, sample_rate, params),
            last_params: params,
            pending_reset: true,
            port_target_freq: std::ptr::null(),
            port_drive: std::ptr::null(),
            port_mix: std::ptr::null(),
            port_audio_in: std::ptr::null(),
            port_audio_out: std::ptr::null_mut(),
        }
    }

    fn connect_port(&mut self, port: usize, data: *mut f32) {
        match port {
            PORT_TARGET_FREQ => self.port_target_freq = data,
            PORT_DRIVE => self.port_drive = data,
            PORT_MIX => self.port_mix = data,
            PORT_AUDIO_IN => self.port_audio_in = data,
            PORT_AUDIO_OUT => self.port_audio_out = data,
            _ => {}
        }
    }

    fn activate(&mut self) {
        self.pending_reset = true;
    }

    unsafe fn run(&mut self, n: usize) {
        let target = unsafe { read_control(self.port_target_freq, 3500.0) };
        let drive = unsafe { read_control(self.port_drive, 0.4) };
        let mix = unsafe { read_control(self.port_mix, 0.3) };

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
        if self.pending_reset {
            self.processor.reset();
            self.pending_reset = false;
        }

        if self.port_audio_in.is_null() || self.port_audio_out.is_null() || n == 0 {
            return;
        }

        for i in 0..n {
            let mut frame = [unsafe { *self.port_audio_in.add(i) }];
            self.processor.process_frame(&mut frame);
            unsafe { *self.port_audio_out.add(i) = frame[0] };
        }
    }

    unsafe fn pass_through(&self, n: usize) {
        unsafe { copy_audio(self.port_audio_in, self.port_audio_out, n, 1.0) };
    }
}

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
