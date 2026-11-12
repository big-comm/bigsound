//! LADSPA wrapper for BigLoud — stereo plugin (2 in / 2 out) so the
//! compressor can detect stereo-linked peaks and preserve the image. The
//! `latency` output port reports the limiter lookahead delay in samples;
//! `volume_l`/`volume_r` take the sink volume ahead of the limiter;
//! `release_ms` sets the limiter release; `limiter` off leaves the peaks
//! as they are.

#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use big_loud::{LoudnessParams, LoudnessProcessor};
use ladspa_wrapper::{
    c_char, c_ulong, c_void, CCharPtrArray, Descriptor, Plugin, PortRangeHint, Ports,
    LADSPA_HINT_BOUNDED_ABOVE, LADSPA_HINT_BOUNDED_BELOW, LADSPA_HINT_DEFAULT_1,
    LADSPA_HINT_DEFAULT_HIGH, LADSPA_HINT_DEFAULT_LOW, LADSPA_HINT_DEFAULT_MAXIMUM,
    LADSPA_HINT_TOGGLED, LADSPA_PORT_AUDIO, LADSPA_PORT_CONTROL, LADSPA_PORT_INPUT,
    LADSPA_PORT_OUTPUT, LADSPA_PROPERTY_HARD_RT_CAPABLE, NO_HINT,
};

// Port layout ---------------------------------------------------------------

const PORT_AMOUNT: usize = 0;
const PORT_CEILING_DB: usize = 1;
const PORT_MIX: usize = 2;
const PORT_AUDIO_IN_L: usize = 3;
const PORT_AUDIO_IN_R: usize = 4;
const PORT_AUDIO_OUT_L: usize = 5;
const PORT_AUDIO_OUT_R: usize = 6;
const PORT_LATENCY: usize = 7;
const PORT_VOLUME_L: usize = 8;
const PORT_VOLUME_R: usize = 9;
const PORT_RELEASE_MS: usize = 10;
const PORT_LIMITER: usize = 11;
const PORT_COUNT: usize = 12;

static PORT_DESCRIPTORS: [i32; PORT_COUNT] = [
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
];

static PORT_NAME_AMOUNT: &[u8] = b"amount\0";
static PORT_NAME_CEILING: &[u8] = b"ceiling_db\0";
static PORT_NAME_MIX: &[u8] = b"mix\0";
static PORT_NAME_INPUT_L: &[u8] = b"Input_L\0";
static PORT_NAME_INPUT_R: &[u8] = b"Input_R\0";
static PORT_NAME_OUTPUT_L: &[u8] = b"Output_L\0";
static PORT_NAME_OUTPUT_R: &[u8] = b"Output_R\0";
static PORT_NAME_LATENCY: &[u8] = b"latency\0";
static PORT_NAME_VOLUME_L: &[u8] = b"volume_l\0";
static PORT_NAME_VOLUME_R: &[u8] = b"volume_r\0";
static PORT_NAME_RELEASE_MS: &[u8] = b"release_ms\0";
static PORT_NAME_LIMITER: &[u8] = b"limiter\0";

static PORT_NAMES: CCharPtrArray<PORT_COUNT> = CCharPtrArray([
    PORT_NAME_AMOUNT.as_ptr() as *const c_char,
    PORT_NAME_CEILING.as_ptr() as *const c_char,
    PORT_NAME_MIX.as_ptr() as *const c_char,
    PORT_NAME_INPUT_L.as_ptr() as *const c_char,
    PORT_NAME_INPUT_R.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT_L.as_ptr() as *const c_char,
    PORT_NAME_OUTPUT_R.as_ptr() as *const c_char,
    PORT_NAME_LATENCY.as_ptr() as *const c_char,
    PORT_NAME_VOLUME_L.as_ptr() as *const c_char,
    PORT_NAME_VOLUME_R.as_ptr() as *const c_char,
    PORT_NAME_RELEASE_MS.as_ptr() as *const c_char,
    PORT_NAME_LIMITER.as_ptr() as *const c_char,
]);

static PORT_HINTS: [PortRangeHint; PORT_COUNT] = [
    // amount: 0..=1, default 0.6 (a bit above middle, FxSound-medium)
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_HIGH,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    // ceiling_db: -12..=0, default high (-3); the graph config sets -1.
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_HIGH,
        lower_bound: -12.0,
        upper_bound: 0.0,
    },
    // mix: 0..=1, default 1 (fully wet)
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_MAXIMUM,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
    NO_HINT,
    NO_HINT,
    NO_HINT,
    NO_HINT,
    // latency: output, samples.
    NO_HINT,
    // volume_l, volume_r: linear 0..=4, default 1.
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_1,
        lower_bound: 0.0,
        upper_bound: 4.0,
    },
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_1,
        lower_bound: 0.0,
        upper_bound: 4.0,
    },
    // release_ms: 5..=200, default low (53.75); the graph config sets 50.
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_DEFAULT_LOW,
        lower_bound: 5.0,
        upper_bound: 200.0,
    },
    // limiter: on by default.
    PortRangeHint {
        hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
            | LADSPA_HINT_BOUNDED_ABOVE
            | LADSPA_HINT_TOGGLED
            | LADSPA_HINT_DEFAULT_1,
        lower_bound: 0.0,
        upper_bound: 1.0,
    },
];

static LABEL: &[u8] = b"big_loud\0";
static NAME: &[u8] = b"BigLoud - loudness shaping (compressor + limiter)\0";
static MAKER: &[u8] = b"BigCommunity / Leonardo Athayde\0";
static COPYRIGHT: &[u8] = b"GPL-3.0-or-later\0";
const UNIQUE_ID: c_ulong = 7778;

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

// Per-instance state -------------------------------------------------------

struct Instance {
    processor: LoudnessProcessor,
    last_params: LoudnessParams,
    /// Set by activate(): the next run() lands the controls on their values.
    pending_reset: bool,
    ports: Ports<PORT_COUNT>,
}

impl Instance {
    /// Linear sink volume per channel, 0..=4.
    ///
    /// # Safety
    /// The volume ports are null or live host buffers from `connect_port`.
    unsafe fn volumes(&self) -> (f32, f32) {
        let volume = |port| unsafe { self.ports.control(port, 1.0) }.clamp(0.0, 4.0);
        (volume(PORT_VOLUME_L), volume(PORT_VOLUME_R))
    }

    /// # Safety
    /// The latency port is null or a live host buffer from `connect_port`.
    unsafe fn report_latency(&self, samples: usize) {
        let port = self.ports.0[PORT_LATENCY];
        if !port.is_null() {
            unsafe { *port = samples as f32 };
        }
    }
}

impl Plugin for Instance {
    fn new(sample_rate: f32) -> Self {
        let params = LoudnessParams::default();
        Self {
            processor: LoudnessProcessor::new(sample_rate, params),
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
        unsafe { self.report_latency(self.processor.latency()) };
    }

    unsafe fn run(&mut self, n: usize) {
        let amount = unsafe { self.ports.control(PORT_AMOUNT, 0.6) };
        let ceiling = unsafe { self.ports.control(PORT_CEILING_DB, -1.0) };
        let mix = unsafe { self.ports.control(PORT_MIX, 1.0) };
        let release_ms = unsafe { self.ports.control(PORT_RELEASE_MS, 50.0) };
        let limiter = unsafe { self.ports.control(PORT_LIMITER, 1.0) } > 0.5;
        let (volume_l, volume_r) = unsafe { self.volumes() };

        let params = LoudnessParams {
            amount: amount.clamp(0.0, 1.0),
            ceiling_db: ceiling.clamp(-12.0, 0.0),
            mix: mix.clamp(0.0, 1.0),
            release_ms: release_ms.clamp(5.0, 200.0),
            limiter,
            bypass: false,
        };

        if params != self.last_params {
            self.processor.set_params(params);
            self.last_params = params;
        }
        self.processor.set_volume(volume_l, volume_r);
        if self.pending_reset {
            self.processor.reset();
            self.pending_reset = false;
        }
        unsafe { self.report_latency(self.processor.latency()) };

        unsafe {
            self.ports.process(
                [PORT_AUDIO_IN_L, PORT_AUDIO_IN_R],
                [PORT_AUDIO_OUT_L, PORT_AUDIO_OUT_R],
                n,
                |[l, r]| (*l, *r) = self.processor.process_stereo(*l, *r),
            );
        }
    }

    /// Keeps the sink volume, which reaches the chain only through these
    /// ports, and reports no latency: the copy has none.
    unsafe fn pass_through(&self, n: usize) {
        unsafe {
            let (volume_l, volume_r) = self.volumes();
            self.report_latency(0);
            self.ports
                .copy(PORT_AUDIO_IN_L, PORT_AUDIO_OUT_L, n, volume_l);
            self.ports
                .copy(PORT_AUDIO_IN_R, PORT_AUDIO_OUT_R, n, volume_r);
        }
    }
}

#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const c_void {
    unsafe { ladspa_wrapper::descriptor_or_null(index, &DESCRIPTOR) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_through_keeps_volume() {
        let mut inst = Instance::new(48000.0);
        let mut left = [0.5_f32, -0.25];
        let mut right = [0.5_f32, -0.25];
        let mut volume_l = 2.0_f32;
        let mut volume_r = 9.0_f32;
        let mut latency = 1.0_f32;
        for (port, data) in [
            (PORT_AUDIO_IN_L, left.as_mut_ptr()),
            (PORT_AUDIO_OUT_L, left.as_mut_ptr()),
            (PORT_AUDIO_IN_R, right.as_mut_ptr()),
            (PORT_AUDIO_OUT_R, right.as_mut_ptr()),
            (PORT_VOLUME_L, &mut volume_l),
            (PORT_VOLUME_R, &mut volume_r),
            (PORT_LATENCY, &mut latency),
        ] {
            inst.connect_port(port, data);
        }
        unsafe { inst.pass_through(2) };
        assert_eq!(left, [1.0, -0.5]);
        assert_eq!(right, [2.0, -1.0], "volume above 4 is clamped");
        assert_eq!(latency, 0.0);
    }
}
