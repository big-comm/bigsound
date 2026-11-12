//! LADSPA wrapper around the BigBass DSP — produces a `cdylib` whose
//! `ladspa_descriptor` symbol a PipeWire filter graph loads to
//! place BigBass into the system-wide audio path.
//!
//! The C-ABI scaffolding lives in `ladspa-wrapper`.

#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use big_bass::{BassEnhancer, BassEnhancerParams};
use ladspa_wrapper::{
    c_char, c_ulong, c_void, CCharPtrArray, Descriptor, Plugin, PortRangeHint, Ports,
    LADSPA_HINT_BOUNDED_ABOVE, LADSPA_HINT_BOUNDED_BELOW, LADSPA_HINT_DEFAULT_0,
    LADSPA_HINT_DEFAULT_HIGH, LADSPA_HINT_DEFAULT_LOW, LADSPA_HINT_DEFAULT_MIDDLE,
    LADSPA_HINT_TOGGLED, LADSPA_PORT_AUDIO, LADSPA_PORT_CONTROL, LADSPA_PORT_INPUT,
    LADSPA_PORT_OUTPUT, LADSPA_PROPERTY_HARD_RT_CAPABLE, NO_HINT,
};

// Port layout -----------------------------------------------------------------

const PORT_TARGET_FREQ: usize = 0;
const PORT_DRIVE: usize = 1;
const PORT_MIX: usize = 2;
const PORT_CUT_DRY: usize = 3;
const PORT_LOUDNESS: usize = 4;
const PORT_AUDIO_IN: usize = 5;
const PORT_AUDIO_OUT: usize = 6;
const PORT_COUNT: usize = 7;

static PORT_DESCRIPTORS: [i32; PORT_COUNT] = [
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
];

static PORT_NAME_TARGET_FREQ: &[u8] = b"target_freq\0";
static PORT_NAME_DRIVE: &[u8] = b"drive\0";
static PORT_NAME_MIX: &[u8] = b"mix\0";
static PORT_NAME_CUT_DRY: &[u8] = b"cut_dry_lows\0";
static PORT_NAME_LOUDNESS: &[u8] = b"loudness_db\0";
static PORT_NAME_INPUT: &[u8] = b"Input\0";
static PORT_NAME_OUTPUT: &[u8] = b"Output\0";

static PORT_NAMES: CCharPtrArray<PORT_COUNT> = CCharPtrArray([
    PORT_NAME_TARGET_FREQ.as_ptr() as *const c_char,
    PORT_NAME_DRIVE.as_ptr() as *const c_char,
    PORT_NAME_MIX.as_ptr() as *const c_char,
    PORT_NAME_CUT_DRY.as_ptr() as *const c_char,
    PORT_NAME_LOUDNESS.as_ptr() as *const c_char,
    PORT_NAME_INPUT.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT.as_ptr() as *const c_char,
]);

static PORT_HINTS: [PortRangeHint; PORT_COUNT] = [
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_LOW,
        lower_bound: 40.0,
        upper_bound: 300.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_MIDDLE,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_MIDDLE,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_TOGGLED
            | LADSPA_HINT_DEFAULT_0,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_HIGH,
        lower_bound: -12.0,
        upper_bound: 12.0,
    },
    NO_HINT,
    NO_HINT,
];

// Plugin metadata. UniqueID 7000-9999 is the LADSPA "experimental/personal"
// range — collision-safe for now.
static LABEL: &[u8] = b"big_bass\0";
static NAME: &[u8] = b"BigBass - psychoacoustic bass enhancement\0";
static MAKER: &[u8] = b"BigCommunity / Leonardo Athayde\0";
static COPYRIGHT: &[u8] = b"GPL-3.0-or-later\0";
const UNIQUE_ID: c_ulong = 7777;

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

// Per-instance state ----------------------------------------------------------

struct Instance {
    enhancer: BassEnhancer,
    last_params: BassEnhancerParams,
    /// Set by activate(): the next run() lands the controls on their values.
    pending_reset: bool,
    ports: Ports<PORT_COUNT>,
}

impl Plugin for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = BassEnhancerParams::default();
        Self {
            enhancer: BassEnhancer::new(1, sample_rate, params),
            last_params: params,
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
        // Snapshot control values; PipeWire only updates them between blocks.
        let target = unsafe { self.ports.control(PORT_TARGET_FREQ, 100.0) };
        let drive = unsafe { self.ports.control(PORT_DRIVE, 0.6) };
        let mix = unsafe { self.ports.control(PORT_MIX, 0.5) };
        let cut = unsafe { self.ports.control(PORT_CUT_DRY, 0.0) };
        let loudness = unsafe { self.ports.control(PORT_LOUDNESS, 4.0) };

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
        if self.pending_reset {
            self.enhancer.reset();
            self.pending_reset = false;
        }

        unsafe {
            self.ports
                .process([PORT_AUDIO_IN], [PORT_AUDIO_OUT], n, |frame| {
                    self.enhancer.process_frame(frame);
                });
        }
    }

    unsafe fn pass_through(&self, n: usize) {
        unsafe { self.ports.copy(PORT_AUDIO_IN, PORT_AUDIO_OUT, n, 1.0) };
    }
}

// Entry point ----------------------------------------------------------------

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}
