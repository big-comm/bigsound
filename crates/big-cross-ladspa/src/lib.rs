//! LADSPA wrapper for BigCross — stereo plugin (2 in / 2 out).

#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use big_cross::{CrossfeedParams, CrossfeedProcessor};
use ladspa_wrapper::{
    c_char, c_ulong, c_void, copy_audio, read_control, CCharPtrArray, Descriptor, Plugin,
    PortRangeHint, LADSPA_HINT_BOUNDED_ABOVE, LADSPA_HINT_BOUNDED_BELOW, LADSPA_HINT_DEFAULT_LOW,
    LADSPA_HINT_DEFAULT_MIDDLE, LADSPA_PORT_AUDIO, LADSPA_PORT_CONTROL, LADSPA_PORT_INPUT,
    LADSPA_PORT_OUTPUT, LADSPA_PROPERTY_HARD_RT_CAPABLE, NO_HINT,
};

const PORT_AMOUNT: usize = 0;
const PORT_CUTOFF: usize = 1;
const PORT_DELAY: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_COUNT: usize = 7;

static PORT_DESCRIPTORS: [i32; PORT_COUNT] = [
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
];

static PORT_NAME_AMOUNT: &[u8] = b"amount\0";
static PORT_NAME_CUTOFF: &[u8] = b"cutoff_hz\0";
static PORT_NAME_DELAY: &[u8] = b"delay_us\0";
static PORT_NAME_INPUT_L: &[u8] = b"Input_L\0";
static PORT_NAME_INPUT_R: &[u8] = b"Input_R\0";
static PORT_NAME_OUTPUT_L: &[u8] = b"Output_L\0";
static PORT_NAME_OUTPUT_R: &[u8] = b"Output_R\0";

static PORT_NAMES: CCharPtrArray<PORT_COUNT> = CCharPtrArray([
    PORT_NAME_AMOUNT.as_ptr() as *const c_char,
    PORT_NAME_CUTOFF.as_ptr() as *const c_char,
    PORT_NAME_DELAY.as_ptr() as *const c_char,
    PORT_NAME_INPUT_L.as_ptr() as *const c_char,
    PORT_NAME_INPUT_R.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT_L.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT_R.as_ptr() as *const c_char,
]);

static PORT_HINTS: [PortRangeHint; PORT_COUNT] = [
    // amount: 0..=1, default 0 (off — speakers don't need it).
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_LOW,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    // cutoff_hz: 400..=1500, default 700.
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_MIDDLE,
        lower_bound: 400.0,
        upper_bound: 1500.0,
    },
    // delay_us: 0..=300, default low (75); the graph config sets 53.
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_LOW,
        lower_bound: 0.0,
        upper_bound: 300.0,
    },
    NO_HINT,
    NO_HINT,
    NO_HINT,
    NO_HINT,
];

static LABEL: &[u8] = b"big_cross\0";
static NAME: &[u8] = b"BigCross - stereo crossfeed (Bauer)\0";
static MAKER: &[u8] = b"BigCommunity / Leonardo Athayde\0";
static COPYRIGHT: &[u8] = b"GPL-3.0-or-later\0";
const UNIQUE_ID: c_ulong = 7781;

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
    processor: CrossfeedProcessor,
    last_params: CrossfeedParams,
    /// Set by activate(): the next run() lands the controls on their values.
    pending_reset: bool,
    port_amount: *const f32,
    port_cutoff: *const f32,
    port_delay: *const f32,
    port_audio_in_l: *const f32,
    port_audio_in_r: *const f32,
    port_audio_out_l: *mut f32,
    port_audio_out_r: *mut f32,
}

impl Plugin for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = CrossfeedParams::default();
        Self {
            processor: CrossfeedProcessor::new(sample_rate, params),
            last_params: params,
            pending_reset: true,
            port_amount: std::ptr::null(),
            port_cutoff: std::ptr::null(),
            port_delay: std::ptr::null(),
            port_audio_in_l: std::ptr::null(),
            port_audio_in_r: std::ptr::null(),
            port_audio_out_l: std::ptr::null_mut(),
            port_audio_out_r: std::ptr::null_mut(),
        }
    }

    fn connect_port(&mut self, port: usize, data: *mut f32) {
        match port {
            PORT_AMOUNT => self.port_amount = data,
            PORT_CUTOFF => self.port_cutoff = data,
            PORT_DELAY => self.port_delay = data,
            PORT_AUDIO_IN_L => self.port_audio_in_l = data,
            PORT_AUDIO_IN_R => self.port_audio_in_r = data,
            PORT_AUDIO_OUT_L => self.port_audio_out_l = data,
            PORT_AUDIO_OUT_R => self.port_audio_out_r = data,
            _ => {}
        }
    }

    fn activate(&mut self) {
        self.pending_reset = true;
    }

    unsafe fn run(&mut self, n: usize) {
        let amount = unsafe { read_control(self.port_amount, 0.0) };
        let cutoff = unsafe { read_control(self.port_cutoff, 700.0) };
        let delay = unsafe { read_control(self.port_delay, 53.0) };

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
        if self.pending_reset {
            self.processor.reset();
            self.pending_reset = false;
        }

        if self.port_audio_in_l.is_null()
            || self.port_audio_in_r.is_null()
            || self.port_audio_out_l.is_null()
            || self.port_audio_out_r.is_null()
            || n == 0
        {
            return;
        }

        for i in 0..n {
            let l = unsafe { *self.port_audio_in_l.add(i) };
            let r = unsafe { *self.port_audio_in_r.add(i) };
            let (out_l, out_r) = self.processor.process_stereo(l, r);
            unsafe {
                *self.port_audio_out_l.add(i) = out_l;
                *self.port_audio_out_r.add(i) = out_r;
            }
        }
    }

    unsafe fn pass_through(&self, n: usize) {
        unsafe {
            copy_audio(self.port_audio_in_l, self.port_audio_out_l, n, 1.0);
            copy_audio(self.port_audio_in_r, self.port_audio_out_r, n, 1.0);
        }
    }
}

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
