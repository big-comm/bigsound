//! Shared LADSPA scaffolding for the BigSound plugin wrappers: the C ABI
//! (`Descriptor`, `PortRangeHint`, the bit-flag constants, the `Sync`
//! impls) and the guarded entry points. Each wrapper carries its port
//! layout and hints, and implements [`Plugin`] for its instance.
//!
//! Reference: <https://www.ladspa.org/ladspa_sdk/ladspa.h.txt>.
//!
//! # Panics
//! The plugins run inside the user's audio server, and a panic that reaches
//! an `extern "C"` boundary aborts that process. Every entry point catches
//! panics. A panic in `instantiate` returns null; a panic in `connect_port`,
//! `activate` or `run` marks the instance failed. A failed instance never
//! calls the DSP again: `run` passes the input through
//! ([`Plugin::pass_through`]), so the device keeps playing unprocessed audio.
//! BigLoud's pass-through also applies its `volume_l`/`volume_r` ports, the
//! only path of the device's software volume into the chain. The default
//! panic hook still reports the panic on stderr.
//!
//! # Faults
//! PipeWire keeps a graph's output control ports out of its `Props`, so a
//! failed instance shows itself with a file: `$XDG_RUNTIME_DIR/bigsound/
//! faults/<pid>-<instance>` holds the plugin label while the instance
//! exists. The daemon reports the files whose process still runs. The file
//! is written once, in the audio thread, after the panic hook already did
//! its own I/O there.
//!
//! # Safety
//! The C-ABI types here are `Sync` because the static `Descriptor` and
//! the `*const c_char` arrays of port names are read-only after init —
//! LADSPA hosts only read them and never mutate. The wrappers must keep
//! the underlying `&[u8]` byte literals alive for the lifetime of the
//! library, which `static` storage already guarantees.

#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

pub use std::ffi::c_ulong;
pub use std::os::raw::{c_char, c_void};

use std::ffi::CStr;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

// LADSPA flag constants -----------------------------------------------------

pub const LADSPA_PROPERTY_HARD_RT_CAPABLE: i32 = 0x4;

pub const LADSPA_PORT_INPUT: i32 = 0x1;
pub const LADSPA_PORT_OUTPUT: i32 = 0x2;
pub const LADSPA_PORT_CONTROL: i32 = 0x4;
pub const LADSPA_PORT_AUDIO: i32 = 0x8;

pub const LADSPA_HINT_BOUNDED_BELOW: i32 = 0x1;
pub const LADSPA_HINT_BOUNDED_ABOVE: i32 = 0x2;
pub const LADSPA_HINT_TOGGLED: i32 = 0x4;
pub const LADSPA_HINT_DEFAULT_0: i32 = 0x200;
pub const LADSPA_HINT_DEFAULT_1: i32 = 0x240;
pub const LADSPA_HINT_DEFAULT_LOW: i32 = 0x80;
pub const LADSPA_HINT_DEFAULT_MIDDLE: i32 = 0xC0;
pub const LADSPA_HINT_DEFAULT_HIGH: i32 = 0x100;
pub const LADSPA_HINT_DEFAULT_MAXIMUM: i32 = 0x140;

// LADSPA C structs ----------------------------------------------------------

#[repr(C)]
pub struct PortRangeHint {
    pub hint_descriptor: i32,
    pub lower_bound: f32,
    pub upper_bound: f32,
}

#[repr(C)]
pub struct Descriptor {
    pub unique_id: c_ulong,
    pub label: *const c_char,
    pub properties: i32,
    pub name: *const c_char,
    pub maker: *const c_char,
    pub copyright: *const c_char,
    pub port_count: c_ulong,
    pub port_descriptors: *const i32,
    pub port_names: *const *const c_char,
    pub port_range_hints: *const PortRangeHint,
    pub impl_data: *mut c_void,
    pub instantiate: Option<unsafe extern "C" fn(*const Descriptor, c_ulong) -> *mut c_void>,
    pub connect_port: Option<unsafe extern "C" fn(*mut c_void, c_ulong, *mut f32)>,
    pub activate: Option<unsafe extern "C" fn(*mut c_void)>,
    pub run: Option<unsafe extern "C" fn(*mut c_void, c_ulong)>,
    pub run_adding: Option<unsafe extern "C" fn(*mut c_void, c_ulong)>,
    pub set_run_adding_gain: Option<unsafe extern "C" fn(*mut c_void, f32)>,
    pub deactivate: Option<unsafe extern "C" fn(*mut c_void)>,
    pub cleanup: Option<unsafe extern "C" fn(*mut c_void)>,
}

// SAFETY: LADSPA `Descriptor` is read-only after static init; hosts only
// read it. The pointers it carries reference `static` byte literals.
unsafe impl Sync for Descriptor {}

/// `[*const c_char; N]` wrapped so the array can live in a `static`
/// without each wrapper redeclaring its own `unsafe impl Sync`.
#[repr(transparent)]
pub struct CCharPtrArray<const N: usize>(pub [*const c_char; N]);

// SAFETY: the underlying byte literals live in `static` storage and are
// never mutated.
unsafe impl<const N: usize> Sync for CCharPtrArray<N> {}

/// Audio ports do not carry hint information — LADSPA hosts ignore the
/// range data on `LADSPA_PORT_AUDIO` ports. Use this for every audio
/// port hint slot.
pub const NO_HINT: PortRangeHint = PortRangeHint {
    hint_descriptor: 0,
    lower_bound: 0.0,
    upper_bound: 0.0,
};

// Helpers used inside `run` --------------------------------------------------

/// Read a control port, falling back to `default` if the host hasn't
/// connected it yet (the spec allows `connect_port` to set null).
///
/// # Safety
/// `ptr` must be either null or a pointer the host gave us through
/// `connect_port` and is keeping alive for the duration of `run`.
#[inline]
unsafe fn read_control(ptr: *const f32, default: f32) -> f32 {
    if ptr.is_null() {
        default
    } else {
        let value = unsafe { *ptr };
        if value.is_finite() {
            value
        } else {
            default
        }
    }
}

/// Copies `n` samples from `input` to `output`, scaled by `gain`; a null
/// buffer copies nothing. The buffers may overlap: LADSPA allows in-place
/// ports.
///
/// # Safety
/// Non-null pointers are live host buffers of at least `n` samples.
unsafe fn copy_audio(input: *const f32, output: *mut f32, n: usize, gain: f32) {
    if input.is_null() || output.is_null() {
        return;
    }
    unsafe { std::ptr::copy(input, output, n) };
    if gain != 1.0 {
        for i in 0..n {
            unsafe { *output.add(i) *= gain };
        }
    }
}

/// The buffers the host connected to an instance, by port index; null
/// while a port is unconnected.
pub struct Ports<const N: usize>(pub [*mut f32; N]);

impl<const N: usize> Ports<N> {
    /// Stores the buffer of `port`; an index outside the layout is ignored.
    pub fn connect(&mut self, port: usize, data: *mut f32) {
        if let Some(slot) = self.0.get_mut(port) {
            *slot = data;
        }
    }

    /// The value of control `port`; `default` while it is unconnected or
    /// not finite.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    pub unsafe fn control(&self, port: usize, default: f32) -> f32 {
        unsafe { read_control(self.0[port], default) }
    }

    /// Runs `process` on each frame of the `inputs` ports and writes it to
    /// the `outputs` ports; does nothing while one of them is unconnected.
    /// A frame is read whole before it is written: ports may be in place.
    ///
    /// # Safety
    /// As for [`Plugin::run`]: each port given holds `n` samples.
    pub unsafe fn process<const C: usize>(
        &self,
        inputs: [usize; C],
        outputs: [usize; C],
        n: usize,
        mut process: impl FnMut(&mut [f32; C]),
    ) {
        let (inputs, outputs) = (
            inputs.map(|port| self.0[port]),
            outputs.map(|port| self.0[port]),
        );
        if inputs.iter().chain(&outputs).any(|buffer| buffer.is_null()) {
            return;
        }
        for i in 0..n {
            // SAFETY: the buffers are non-null, and the caller keeps them
            // live for `n` samples.
            let mut frame = inputs.map(|buffer| unsafe { *buffer.add(i) });
            process(&mut frame);
            for (buffer, sample) in outputs.iter().zip(frame) {
                unsafe { *buffer.add(i) = sample };
            }
        }
    }

    /// Copies audio port `input` to `output`, scaled by `gain`; nothing
    /// while either is unconnected. The ports may share a buffer.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    pub unsafe fn copy(&self, input: usize, output: usize, n: usize, gain: f32) {
        unsafe { copy_audio(self.0[input], self.0[output], n, gain) };
    }
}

impl<const N: usize> Default for Ports<N> {
    fn default() -> Self {
        Self([std::ptr::null_mut(); N])
    }
}

/// Helper for the `#[no_mangle] pub extern "C" fn ladspa_descriptor`
/// entry point. The wrapper still needs to declare the export itself
/// (cdylib symbols can't be re-exported from a dependency), but this
/// hides the index/null bookkeeping.
///
/// # Safety
/// `descriptor` must point to a `'static` `Descriptor` whose fields all
/// reference data that lives for the program's lifetime.
#[inline]
pub unsafe fn descriptor_or_null(index: c_ulong, descriptor: &'static Descriptor) -> *const c_void {
    catch_unwind(|| {
        if index == 0 {
            descriptor as *const Descriptor as *const c_void
        } else {
            std::ptr::null()
        }
    })
    .unwrap_or(std::ptr::null())
}

// Guarded entry points.

/// One plugin instance, driven by the entry points below.
pub trait Plugin {
    /// Builds an instance; `sample_rate` is within 8000..=768000 Hz.
    fn new(sample_rate: f32) -> Self;

    /// Stores the host buffer of `port`; null disconnects it.
    fn connect_port(&mut self, port: usize, data: *mut f32);

    fn activate(&mut self);

    /// Processes `n` samples.
    ///
    /// # Safety
    /// Every pointer stored by `connect_port` is null or a live host buffer:
    /// `n` samples for an audio port, one value for a control port.
    unsafe fn run(&mut self, n: usize);

    /// Copies each audio input to its output, for a failed instance. Reads
    /// ports only, never the DSP state, which a panic may have left broken.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    unsafe fn pass_through(&self, n: usize);
}

struct Guarded<P> {
    plugin: P,
    failed: bool,
    /// The plugin label, written into the fault file.
    label: &'static [u8],
    /// Where this instance's fault file goes; `None` without a runtime
    /// directory.
    fault_file: Option<PathBuf>,
}

impl<P> Guarded<P> {
    /// Marks the instance failed and writes its fault file once.
    fn fail(&mut self) {
        if self.failed {
            return;
        }
        self.failed = true;
        if let Some(file) = &self.fault_file {
            let mut dir = std::fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
            let _ = file
                .parent()
                .map_or(Ok(()), |parent| dir.recursive(true).create(parent))
                .and_then(|()| std::fs::write(file, self.label));
        }
    }
}

/// Runs `body` on the plugin, failing the instance if it panics.
fn guard<P>(inst: &mut Guarded<P>, body: impl FnOnce(&mut P)) {
    if catch_unwind(AssertUnwindSafe(|| body(&mut inst.plugin))).is_err() {
        inst.fail();
    }
}

/// LADSPA `instantiate`: null for an unsupported sample rate or a panic.
///
/// # Safety
/// `descriptor` is null or one of the wrappers' static descriptors.
pub unsafe extern "C" fn instantiate<P: Plugin>(
    descriptor: *const Descriptor,
    sample_rate: c_ulong,
) -> *mut c_void {
    if !(8000..=768000).contains(&sample_rate) {
        return std::ptr::null_mut();
    }
    // SAFETY: a static descriptor's label is a static C string.
    let label: &'static [u8] = match unsafe { descriptor.as_ref() } {
        Some(d) if !d.label.is_null() => unsafe { CStr::from_ptr(d.label) }.to_bytes(),
        _ => b"unknown",
    };
    catch_unwind(|| {
        let plugin = P::new(sample_rate as f32);
        let inst = Box::into_raw(Box::new(Guarded {
            plugin,
            failed: false,
            label,
            fault_file: None,
        }));
        // The instance's address names its file among the process's own.
        unsafe {
            (*inst).fault_file = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| {
                PathBuf::from(dir).join("bigsound/faults").join(format!(
                    "{}-{:x}",
                    std::process::id(),
                    inst as usize
                ))
            });
        }
        inst as *mut c_void
    })
    .unwrap_or(std::ptr::null_mut())
}

/// LADSPA `connect_port`. A failed instance still records its buffers for
/// the pass-through.
///
/// # Safety
/// `handle` comes from [`instantiate`] with the same `P` and is not cleaned up.
pub unsafe extern "C" fn connect_port<P: Plugin>(
    handle: *mut c_void,
    port: c_ulong,
    data: *mut f32,
) {
    let inst = unsafe { &mut *handle.cast::<Guarded<P>>() };
    guard(inst, |plugin| plugin.connect_port(port as usize, data));
}

/// LADSPA `activate`.
///
/// # Safety
/// As for [`connect_port`].
pub unsafe extern "C" fn activate<P: Plugin>(handle: *mut c_void) {
    let inst = unsafe { &mut *handle.cast::<Guarded<P>>() };
    if !inst.failed {
        guard(inst, P::activate);
    }
}

/// LADSPA `run`: the plugin's `run`, or its pass-through once it has failed.
///
/// # Safety
/// As for [`connect_port`], and the connected buffers hold `sample_count`
/// samples.
pub unsafe extern "C" fn run<P: Plugin>(handle: *mut c_void, sample_count: c_ulong) {
    let inst = unsafe { &mut *handle.cast::<Guarded<P>>() };
    let n = sample_count as usize;
    if !inst.failed {
        guard(inst, |plugin| unsafe { plugin.run(n) });
    }
    if inst.failed {
        // A panicking pass-through leaves the output as it is.
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { inst.plugin.pass_through(n) }));
    }
}

/// LADSPA `cleanup`: removes a failed instance's fault file. A panic
/// while dropping leaks the rest of the instance.
///
/// # Safety
/// As for [`connect_port`]; `handle` is not used again.
pub unsafe extern "C" fn cleanup<P: Plugin>(handle: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let inst = unsafe { Box::from_raw(handle.cast::<Guarded<P>>()) };
        if let (true, Some(file)) = (inst.failed, &inst.fault_file) {
            let _ = std::fs::remove_file(file);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mono plugin that doubles its input and panics in the call named by
    /// `panic_in`, or in `new` at 8 kHz.
    struct Probe {
        input: *const f32,
        output: *mut f32,
        runs: usize,
        panic_in: &'static str,
    }

    impl Plugin for Probe {
        fn new(sample_rate: f32) -> Self {
            assert!(sample_rate != 8000.0, "probe panics in new");
            Self {
                input: std::ptr::null(),
                output: std::ptr::null_mut(),
                runs: 0,
                panic_in: "",
            }
        }

        fn connect_port(&mut self, port: usize, data: *mut f32) {
            assert!(
                self.panic_in != "connect_port",
                "probe panics in connect_port"
            );
            match port {
                0 => self.input = data,
                _ => self.output = data,
            }
        }

        fn activate(&mut self) {
            assert!(self.panic_in != "activate", "probe panics in activate");
        }

        unsafe fn run(&mut self, n: usize) {
            self.runs += 1;
            assert!(self.panic_in != "run", "probe panics in run");
            for i in 0..n {
                unsafe { *self.output.add(i) = 2.0 * *self.input.add(i) };
            }
        }

        unsafe fn pass_through(&self, n: usize) {
            unsafe { copy_audio(self.input, self.output, n, 1.0) };
        }
    }

    fn probe(handle: *mut c_void) -> &'static mut Guarded<Probe> {
        unsafe { &mut *handle.cast::<Guarded<Probe>>() }
    }

    #[test]
    fn ports_process_in_place_and_apart() {
        let mut left = [1.0_f32, 2.0, 3.0];
        let mut right = [10.0_f32, 20.0, 30.0];
        let mut out_right = [0.0_f32; 3];
        // A host hands one pointer to ports that share a buffer.
        let in_place = left.as_mut_ptr();
        let mut ports = Ports::<4>::default();
        ports.connect(0, in_place);
        ports.connect(1, right.as_mut_ptr());
        ports.connect(2, in_place);
        ports.connect(3, out_right.as_mut_ptr());
        ports.connect(4, std::ptr::null_mut());
        unsafe { ports.process([0, 1], [2, 3], 3, |[l, r]| (*l, *r) = (*r, *l)) };
        assert_eq!((left, out_right), ([10.0, 20.0, 30.0], [1.0, 2.0, 3.0]));
    }

    #[test]
    fn unconnected_ports_leave_output_alone() {
        let mut input = [1.0_f32; 2];
        let mut output = [5.0_f32; 2];
        let mut ports = Ports::<3>::default();
        ports.connect(0, input.as_mut_ptr());
        ports.connect(2, output.as_mut_ptr());
        unsafe {
            ports.process([0, 1], [2, 2], 2, |frame| *frame = [0.0; 2]);
            ports.copy(1, 2, 2, 1.0);
        }
        assert_eq!(output, [5.0; 2]);
        assert_eq!(unsafe { ports.control(1, 0.7) }, 0.7);
    }

    #[test]
    fn copy_scales_in_place() {
        let mut buffer = [1.0_f32, -2.0];
        let shared = buffer.as_mut_ptr();
        let mut ports = Ports::<2>::default();
        ports.connect(0, shared);
        ports.connect(1, shared);
        unsafe { ports.copy(0, 1, 2, 0.5) };
        assert_eq!(buffer, [0.5, -1.0]);
    }

    #[test]
    fn panicking_new_returns_null() {
        assert!(unsafe { instantiate::<Probe>(std::ptr::null(), 8000) }.is_null());
    }

    #[test]
    fn panic_fails_instance_to_pass_through() {
        for entry in ["connect_port", "activate", "run"] {
            let handle = unsafe { instantiate::<Probe>(std::ptr::null(), 48000) };
            assert!(!handle.is_null());
            let dir = std::env::temp_dir().join(format!(
                "bigsound-fault-test-{}-{entry}",
                std::process::id()
            ));
            let file = dir.join("faults/instance");
            probe(handle).fault_file = Some(file.clone());
            let mut input = [0.25_f32, -0.5, 1.0];
            let mut output = [0.0_f32; 3];
            // The host's pointers, taken once: a new borrow of the arrays
            // would invalidate the ones the instance holds.
            let (input_ptr, output_ptr) = (input.as_mut_ptr(), output.as_mut_ptr());
            unsafe {
                connect_port::<Probe>(handle, 0, input_ptr);
                connect_port::<Probe>(handle, 1, output_ptr);
                run::<Probe>(handle, 3);
            }
            assert_eq!(output, [0.5, -1.0, 2.0], "{entry}: healthy run");
            assert!(!file.exists(), "{entry}: fault file of a healthy instance");

            probe(handle).plugin.panic_in = entry;
            unsafe {
                match entry {
                    "connect_port" => connect_port::<Probe>(handle, 1, output_ptr),
                    "activate" => activate::<Probe>(handle),
                    _ => {}
                }
                run::<Probe>(handle, 3);
            }
            assert!(probe(handle).failed, "{entry}: instance not failed");
            assert_eq!(
                std::fs::read(&file).unwrap(),
                b"unknown",
                "{entry}: fault file"
            );
            assert_eq!(output, input, "{entry}: failing run");

            unsafe {
                input_ptr.cast::<[f32; 3]>().write([0.1, 0.2, 0.3]);
                activate::<Probe>(handle);
                run::<Probe>(handle, 3);
            }
            assert_eq!(output, input, "{entry}: later run");
            let expected_runs = if entry == "run" { 2 } else { 1 };
            assert_eq!(
                probe(handle).plugin.runs,
                expected_runs,
                "{entry}: DSP called"
            );
            unsafe { cleanup::<Probe>(handle) };
            assert!(!file.exists(), "{entry}: fault file left behind");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
