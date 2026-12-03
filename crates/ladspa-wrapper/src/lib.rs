//! Shared LADSPA scaffolding for the BigSound plugin wrappers: the C ABI
//! (`Descriptor`, `PortRangeHint`, the bit-flag constants), the descriptor
//! builder and the guarded entry points. Each wrapper declares its ports in
//! a [`PortTable`], builds its descriptor with [`descriptor`] and implements
//! [`Plugin`] for its instance.
//!
//! Reference: <https://www.ladspa.org/ladspa_sdk/ladspa.h.txt>.
//!
//! # Panics
//! The plugins run inside the user's audio server, and a panic that reaches
//! an `extern "C"` boundary aborts that process. Every entry point catches
//! panics. A panic in `instantiate` returns null; a panic in `activate` or
//! `run` marks the instance failed. A failed instance never calls the DSP
//! again: `run` passes the input through ([`Plugin::pass_through`]), so the
//! device keeps playing unprocessed audio. BigLoud's pass-through also
//! applies its `volume_l`/`volume_r` ports, the only path of the device's
//! software volume into the chain. The default panic hook still reports the
//! panic on stderr.
//!
//! # Faults
//! PipeWire keeps a graph's output control ports out of its `Props`, so a
//! failed instance shows itself with a file: `$XDG_RUNTIME_DIR/bigsound/
//! faults/<pid>-<instance>` holds the plugin label while the instance
//! exists. The window, `bigsound status` and `bigsound notify-faults`
//! report the files whose process still runs.
//!
//! The file is written once, in the audio thread, at the panic. In a
//! device's audio converter, where BigSound's graph runs, PipeWire's filter
//! graph (spa `filter-graph.c`) calls `activate` once, right after
//! `instantiate`; on a running instance it calls only `connect_port` and
//! `run`, both from its data thread each cycle, until `deactivate` and
//! `cleanup` take the instance down with its graph. No entry point off the
//! audio thread comes while a failed instance plays, so a write deferred to
//! one would never show the fault. The panic hook has already done its own
//! I/O on that thread.
//!
//! # Safety
//! [`Descriptor`] and [`PortTable`] are `Sync` because they hold pointers
//! only to `'static` C string literals and `static` arrays, which nothing
//! mutates: LADSPA hosts only read them.

pub use std::ffi::{c_ulong, c_void};

use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

// LADSPA flag constants

// Kept though a panic writes the fault file once, on the audio thread: that
// is the instance failing, and every run after it only copies, which is what
// a host schedules by.
const LADSPA_PROPERTY_HARD_RT_CAPABLE: i32 = 0x4;

const LADSPA_PORT_INPUT: i32 = 0x1;
const LADSPA_PORT_OUTPUT: i32 = 0x2;
const LADSPA_PORT_CONTROL: i32 = 0x4;
const LADSPA_PORT_AUDIO: i32 = 0x8;

const LADSPA_HINT_BOUNDED_BELOW: i32 = 0x1;
const LADSPA_HINT_BOUNDED_ABOVE: i32 = 0x2;
const LADSPA_HINT_TOGGLED: i32 = 0x4;
const LADSPA_HINT_DEFAULT_MINIMUM: i32 = 0x40;
const LADSPA_HINT_DEFAULT_LOW: i32 = 0x80;
const LADSPA_HINT_DEFAULT_MIDDLE: i32 = 0xC0;
const LADSPA_HINT_DEFAULT_HIGH: i32 = 0x100;
const LADSPA_HINT_DEFAULT_MAXIMUM: i32 = 0x140;
const LADSPA_HINT_DEFAULT_0: i32 = 0x200;
const LADSPA_HINT_DEFAULT_1: i32 = 0x240;
const LADSPA_HINT_DEFAULT_100: i32 = 0x280;
const LADSPA_HINT_DEFAULT_440: i32 = 0x2C0;

/// The `LADSPA_HINT_DEFAULT_*` of a linear control over `lower..=upper`
/// whose value, as ladspa.h defines it, lies nearest `default`; on a tie
/// the first in ladspa.h's fixed values, then minimum to maximum. LADSPA
/// names no other default, so a host may start a control off its module's
/// default; BigSound's graph sets every control.
const fn default_hint(lower: f32, upper: f32, default: f32) -> i32 {
    let candidates = [
        (LADSPA_HINT_DEFAULT_0, 0.0),
        (LADSPA_HINT_DEFAULT_1, 1.0),
        (LADSPA_HINT_DEFAULT_100, 100.0),
        (LADSPA_HINT_DEFAULT_440, 440.0),
        (LADSPA_HINT_DEFAULT_MINIMUM, lower),
        (LADSPA_HINT_DEFAULT_LOW, lower * 0.75 + upper * 0.25),
        (LADSPA_HINT_DEFAULT_MIDDLE, lower * 0.5 + upper * 0.5),
        (LADSPA_HINT_DEFAULT_HIGH, lower * 0.25 + upper * 0.75),
        (LADSPA_HINT_DEFAULT_MAXIMUM, upper),
    ];
    let mut best = (LADSPA_HINT_DEFAULT_MINIMUM, f32::INFINITY);
    let mut i = 0;
    while i < candidates.len() {
        let (hint, value) = candidates[i];
        let distance = (value - default).abs();
        if lower <= value && value <= upper && distance < best.1 {
            best = (hint, distance);
        }
        i += 1;
    }
    best.0
}

/// Every BigSound plugin carries the same maker and license.
const MAKER: &CStr = c"BigCommunity / Leonardo Athayde";
const COPYRIGHT: &CStr = c"GPL-3.0-or-later";

// LADSPA C structs

#[derive(Clone, Copy)]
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

// SAFETY: a `Descriptor` is built once into a `static` and points only at
// `'static` C strings, a `static` `PortTable` and functions; hosts only
// read it.
unsafe impl Sync for Descriptor {}

/// Hosts ignore the range of an audio or output port.
const NO_HINT: PortRangeHint = PortRangeHint {
    hint_descriptor: 0,
    lower_bound: 0.0,
    upper_bound: 0.0,
};

/// One row of a plugin's port layout.
#[derive(Clone, Copy)]
pub struct Port {
    descriptor: i32,
    name: &'static CStr,
    hint: PortRangeHint,
}

impl Port {
    /// An input control over `min..=max` whose default hint is the one
    /// nearest `default` (LADSPA has a few, see `default_hint`). The values
    /// are a module's `Control`.
    pub const fn control(name: &'static CStr, min: f64, max: f64, default: f64) -> Self {
        let (lower, upper) = (min as f32, max as f32);
        Self::bounded(
            name,
            lower,
            upper,
            default_hint(lower, upper, default as f32),
        )
    }

    /// A switch, on by default when `default` is above 0.5; read with
    /// [`Ports::switch`]. LADSPA allows a toggle no hint but its default.
    pub const fn toggle(name: &'static CStr, default: f64) -> Self {
        let hint = if default > 0.5 {
            LADSPA_HINT_DEFAULT_1
        } else {
            LADSPA_HINT_DEFAULT_0
        };
        Self {
            descriptor: LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
            name,
            hint: PortRangeHint {
                hint_descriptor: LADSPA_HINT_TOGGLED | hint,
                lower_bound: 0.0,
                upper_bound: 1.0,
            },
        }
    }

    const fn bounded(name: &'static CStr, lower: f32, upper: f32, hints: i32) -> Self {
        Self {
            descriptor: LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
            name,
            hint: PortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | hints,
                lower_bound: lower,
                upper_bound: upper,
            },
        }
    }

    /// A control the plugin writes for the host.
    pub const fn control_output(name: &'static CStr) -> Self {
        Self {
            descriptor: LADSPA_PORT_OUTPUT | LADSPA_PORT_CONTROL,
            name,
            hint: NO_HINT,
        }
    }

    pub const fn audio_input(name: &'static CStr) -> Self {
        Self {
            descriptor: LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
            name,
            hint: NO_HINT,
        }
    }

    pub const fn audio_output(name: &'static CStr) -> Self {
        Self {
            descriptor: LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
            name,
            hint: NO_HINT,
        }
    }
}

/// A plugin's ports as the three parallel arrays a [`Descriptor`] points
/// into; the index of a [`Port`] row is its LADSPA port number.
pub struct PortTable<const N: usize> {
    descriptors: [i32; N],
    names: [*const c_char; N],
    hints: [PortRangeHint; N],
}

// SAFETY: the names point at `'static` C string literals; the table lives
// in a `static` and nothing mutates it.
unsafe impl<const N: usize> Sync for PortTable<N> {}

impl<const N: usize> PortTable<N> {
    pub const fn new(ports: [Port; N]) -> Self {
        let mut table = Self {
            descriptors: [0; N],
            names: [std::ptr::null(); N],
            hints: [NO_HINT; N],
        };
        let mut i = 0;
        while i < N {
            table.descriptors[i] = ports[i].descriptor;
            table.names[i] = ports[i].name.as_ptr();
            table.hints[i] = ports[i].hint;
            i += 1;
        }
        table
    }
}

/// The descriptor of plugin `P`: hard realtime capable, BigSound's maker and
/// license, `ports`, and the guarded entry points below.
pub const fn descriptor<P: Plugin<N>, const N: usize>(
    unique_id: c_ulong,
    label: &'static CStr,
    name: &'static CStr,
    ports: &'static PortTable<N>,
) -> Descriptor {
    Descriptor {
        unique_id,
        label: label.as_ptr(),
        properties: LADSPA_PROPERTY_HARD_RT_CAPABLE,
        name: name.as_ptr(),
        maker: MAKER.as_ptr(),
        copyright: COPYRIGHT.as_ptr(),
        port_count: N as c_ulong,
        port_descriptors: ports.descriptors.as_ptr(),
        port_names: ports.names.as_ptr(),
        port_range_hints: ports.hints.as_ptr(),
        impl_data: std::ptr::null_mut(),
        instantiate: Some(instantiate::<P, N>),
        connect_port: Some(connect_port::<P, N>),
        activate: Some(activate::<P, N>),
        run: Some(run::<P, N>),
        run_adding: None,
        set_run_adding_gain: None,
        deactivate: None,
        cleanup: Some(cleanup::<P, N>),
    }
}

// Helpers used inside `run`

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
        // SAFETY: `ptr` is non-null, and the caller keeps it live through `run`.
        let value = unsafe { *ptr };
        if value.is_finite() { value } else { default }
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
    // SAFETY: both buffers are non-null and hold `n` samples (the caller's contract); `copy` allows them to overlap.
    unsafe { std::ptr::copy(input, output, n) };
    if gain != 1.0 {
        for i in 0..n {
            // SAFETY: `i < n`, within the `n` samples of `output`.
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

    /// Whether toggle `port` is on, by LADSPA's rule: above 0; `default`
    /// while it is unconnected or not finite.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    pub unsafe fn switch(&self, port: usize, default: bool) -> bool {
        let off = if default { 1.0 } else { 0.0 };
        // SAFETY: the caller's contract.
        unsafe { self.control(port, off) > 0.0 }
    }

    /// The value of control `port`; `default` while it is unconnected or
    /// not finite.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    pub unsafe fn control(&self, port: usize, default: f32) -> f32 {
        // SAFETY: the caller keeps every connected port live, as `Plugin::run` requires.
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
                // SAFETY: as for the read above: non-null, live for `n` samples.
                unsafe { *buffer.add(i) = sample };
            }
        }
    }

    /// Copies audio ports `inputs` to `outputs`, each scaled by its gain.
    /// With every port connected a frame is read whole before it is written,
    /// so any port may share a buffer with any other; otherwise each pair
    /// with both ports connected is copied on its own.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    pub unsafe fn copy<const C: usize>(
        &self,
        inputs: [usize; C],
        outputs: [usize; C],
        n: usize,
        gains: [f32; C],
    ) {
        if inputs
            .iter()
            .chain(&outputs)
            .all(|&port| !self.0[port].is_null())
        {
            // SAFETY: the caller's contract, as `process` requires.
            unsafe {
                self.process(inputs, outputs, n, |frame| {
                    for (sample, gain) in frame.iter_mut().zip(gains) {
                        *sample *= gain;
                    }
                });
            }
            return;
        }
        for ((input, output), gain) in inputs.into_iter().zip(outputs).zip(gains) {
            // SAFETY: the caller keeps every connected port live for `n` samples, as `Plugin::run` requires.
            unsafe { copy_audio(self.0[input], self.0[output], n, gain) };
        }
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
/// hides the index/null bookkeeping: index `i` is `descriptors[i]`.
///
/// # Safety
/// Each descriptor must be `'static`, with fields that all reference data
/// that lives for the program's lifetime.
#[inline]
pub unsafe fn descriptor_or_null(
    index: c_ulong,
    descriptors: &[&'static Descriptor],
) -> *const c_void {
    caught(|| {
        usize::try_from(index)
            .ok()
            .and_then(|index| descriptors.get(index))
            .map_or(std::ptr::null(), |descriptor| {
                *descriptor as *const Descriptor as *const c_void
            })
    })
    .unwrap_or(std::ptr::null())
}

/// Runs `body`; `None` when it panics. The panic's payload is leaked, never
/// dropped: its destructor could panic again, past the C boundary.
fn caught<T>(body: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => Some(value),
        Err(payload) => {
            std::mem::forget(payload);
            None
        }
    }
}

// Guarded entry points.

/// One plugin instance with `N` ports, driven by the entry points below,
/// which keep its port buffers.
pub trait Plugin<const N: usize> {
    /// Builds an instance; `sample_rate` is within 8000..=768000 Hz.
    fn new(sample_rate: f32) -> Self;

    /// Called by the host's `activate`, before the run it resets.
    fn activate(&mut self, _ports: &Ports<N>) {}

    /// Processes `n` samples. `reset` is set on the first run after
    /// `instantiate` or `activate`: the plugin clears its state and lands
    /// its controls on their values.
    ///
    /// # Safety
    /// Every port in `ports` is null or a live host buffer: `n` samples for
    /// an audio port, one value for a control port.
    unsafe fn run(&mut self, ports: &Ports<N>, n: usize, reset: bool);

    /// Copies each audio input to its output, for a failed instance. Takes
    /// no instance: the DSP state may have been left broken by a panic.
    ///
    /// # Safety
    /// As for [`Plugin::run`].
    unsafe fn pass_through(ports: &Ports<N>, n: usize);
}

struct Guarded<P, const N: usize> {
    plugin: P,
    ports: Ports<N>,
    /// Set by `instantiate` and `activate`; the next `run` takes it.
    reset: bool,
    failed: bool,
    /// The plugin label, written into the fault file.
    label: &'static [u8],
    /// Where this instance's fault file goes; `None` without a runtime
    /// directory.
    fault_file: Option<PathBuf>,
}

impl<P, const N: usize> Guarded<P, N> {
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

    /// Runs `body` on the plugin, failing the instance if it panics.
    fn guard(&mut self, body: impl FnOnce(&mut P, &Ports<N>)) {
        if caught(|| body(&mut self.plugin, &self.ports)).is_none() {
            self.fail();
        }
    }
}

/// LADSPA `instantiate`: null for an unsupported sample rate or a panic.
///
/// # Safety
/// `descriptor` is null or one of the wrappers' static descriptors.
unsafe extern "C" fn instantiate<P: Plugin<N>, const N: usize>(
    descriptor: *const Descriptor,
    sample_rate: c_ulong,
) -> *mut c_void {
    if !(8000..=768000).contains(&sample_rate) {
        return std::ptr::null_mut();
    }
    // SAFETY: a static descriptor's label is a static C string.
    let label: &'static [u8] = match unsafe { descriptor.as_ref() } {
        // SAFETY: a static descriptor's non-null label is a static C string.
        Some(d) if !d.label.is_null() => unsafe { CStr::from_ptr(d.label) }.to_bytes(),
        _ => b"unknown",
    };
    caught(|| {
        let plugin = P::new(sample_rate as f32);
        let inst = Box::into_raw(Box::new(Guarded {
            plugin,
            ports: Ports::<N>::default(),
            reset: true,
            failed: false,
            label,
            fault_file: None,
        }));
        // The instance's address names its file among the process's own.
        // SAFETY: `inst` was just made by `Box::into_raw`, and nothing else holds it yet.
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

/// LADSPA `connect_port`: stores the buffer, also for a failed instance,
/// whose pass-through reads it. Runs no plugin code.
///
/// # Safety
/// `handle` comes from [`instantiate`] with the same `P` and is not cleaned up.
unsafe extern "C" fn connect_port<P: Plugin<N>, const N: usize>(
    handle: *mut c_void,
    port: c_ulong,
    data: *mut f32,
) {
    // SAFETY: `handle` is a live `Guarded<P, N>` from `instantiate`, and the host calls one entry point of an instance at a time.
    let inst = unsafe { &mut *handle.cast::<Guarded<P, N>>() };
    inst.ports.connect(port as usize, data);
}

/// LADSPA `activate`: the next run resets the plugin.
///
/// # Safety
/// As for [`connect_port`].
unsafe extern "C" fn activate<P: Plugin<N>, const N: usize>(handle: *mut c_void) {
    // SAFETY: as in `connect_port`.
    let inst = unsafe { &mut *handle.cast::<Guarded<P, N>>() };
    if !inst.failed {
        inst.reset = true;
        inst.guard(P::activate);
    }
}

/// LADSPA `run`: the plugin's `run`, or its pass-through once it has failed.
///
/// # Safety
/// As for [`connect_port`], and the connected buffers hold `sample_count`
/// samples.
unsafe extern "C" fn run<P: Plugin<N>, const N: usize>(handle: *mut c_void, sample_count: c_ulong) {
    // SAFETY: as in `connect_port`.
    let inst = unsafe { &mut *handle.cast::<Guarded<P, N>>() };
    let n = sample_count as usize;
    if !inst.failed {
        let reset = std::mem::take(&mut inst.reset);
        // SAFETY: the host keeps the connected buffers live for `n` samples.
        inst.guard(|plugin, ports| unsafe { plugin.run(ports, n, reset) });
    }
    if inst.failed {
        // A panicking pass-through leaves the output as it is.
        // SAFETY: as for `run` above.
        let _ = caught(|| unsafe { P::pass_through(&inst.ports, n) });
    }
}

/// LADSPA `cleanup`: removes a failed instance's fault file. A panic
/// while dropping leaks the rest of the instance.
///
/// # Safety
/// As for [`connect_port`]; `handle` is not used again.
unsafe extern "C" fn cleanup<P: Plugin<N>, const N: usize>(handle: *mut c_void) {
    let _ = caught(|| {
        // SAFETY: `handle` came from `Box::into_raw` in `instantiate`, and the host never uses it again.
        let inst = unsafe { Box::from_raw(handle.cast::<Guarded<P, N>>()) };
        if let (true, Some(file)) = (inst.failed, &inst.fault_file) {
            let _ = std::fs::remove_file(file);
        }
    });
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    /// Mono plugin that doubles port 0 into port 1, records each run's
    /// `reset`, and panics in the call named by `panic_in`, or in `new` at
    /// 8 kHz.
    struct Probe {
        resets: Vec<bool>,
        panic_in: &'static str,
    }

    impl Plugin<2> for Probe {
        fn new(sample_rate: f32) -> Self {
            assert!(sample_rate != 8000.0, "probe panics in new");
            Self {
                resets: Vec::new(),
                panic_in: "",
            }
        }

        fn activate(&mut self, _ports: &Ports<2>) {
            assert!(self.panic_in != "activate", "probe panics in activate");
        }

        unsafe fn run(&mut self, ports: &Ports<2>, n: usize, reset: bool) {
            self.resets.push(reset);
            assert!(self.panic_in != "run", "probe panics in run");
            // SAFETY: the test owns these buffers and the instance, live through the call.
            unsafe { ports.process([0], [1], n, |[sample]| *sample *= 2.0) };
        }

        unsafe fn pass_through(ports: &Ports<2>, n: usize) {
            // SAFETY: the test owns these buffers and the instance, live through the call.
            unsafe { ports.copy([0], [1], n, [1.0]) };
        }
    }

    fn probe(handle: *mut c_void) -> &'static mut Guarded<Probe, 2> {
        // SAFETY: the test owns these buffers and the instance, live through the call.
        unsafe { &mut *handle.cast::<Guarded<Probe, 2>>() }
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
        // SAFETY: the test owns these buffers and the instance, live through the call.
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
        // SAFETY: the test owns these buffers and the instance, live through the call.
        unsafe {
            ports.process([0, 1], [2, 2], 2, |frame| *frame = [0.0; 2]);
            ports.copy([1], [2], 2, [1.0]);
        }
        assert_eq!(output, [5.0; 2]);
        // SAFETY: the test owns these buffers and the instance, live through the call.
        assert_eq!(unsafe { ports.control(1, 0.7) }, 0.7);
    }

    /// A control the host left at NaN or infinity reads as the default.
    #[test]
    fn non_finite_control_reads_default() {
        for (value, read) in [
            (0.25, 0.25),
            (f32::NAN, 0.7),
            (f32::INFINITY, 0.7),
            (f32::NEG_INFINITY, 0.7),
        ] {
            let mut control = value;
            let mut ports = Ports::<1>::default();
            ports.connect(0, &raw mut control);
            // SAFETY: the test owns `control`, live through the call.
            assert_eq!(unsafe { ports.control(0, 0.7) }, read, "{value}");
        }
    }

    #[test]
    fn copy_scales_in_place() {
        let mut buffer = [1.0_f32, -2.0];
        let shared = buffer.as_mut_ptr();
        let mut ports = Ports::<2>::default();
        ports.connect(0, shared);
        ports.connect(1, shared);
        // SAFETY: the test owns these buffers and the instance, live through the call.
        unsafe { ports.copy([0], [1], 2, [0.5]) };
        assert_eq!(buffer, [0.5, -1.0]);
    }

    /// A panic whose payload panics again when dropped stays inside.
    #[test]
    fn panicking_payload_is_contained() {
        struct Bomb;
        impl Drop for Bomb {
            fn drop(&mut self) {
                panic!("the payload's destructor panics");
            }
        }
        assert!(caught(|| std::panic::panic_any(Bomb)).is_none());
        assert_eq!(caught(|| 7), Some(7));
    }

    /// A host may hand one channel's input to the other's output: each
    /// channel still copies its own input.
    #[test]
    fn copy_reads_frame_before_writing() {
        let mut left = [1.0_f32, 2.0];
        let mut right = [10.0_f32, 20.0];
        let mut ports = Ports::<4>::default();
        ports.connect(0, left.as_mut_ptr());
        ports.connect(1, right.as_mut_ptr());
        ports.connect(2, right.as_mut_ptr());
        ports.connect(3, left.as_mut_ptr());
        // SAFETY: the test owns these buffers and the instance, live through the call.
        unsafe { ports.copy([0, 1], [2, 3], 2, [1.0, 0.5]) };
        assert_eq!((right, left), ([1.0, 2.0], [5.0, 10.0]));
    }

    /// LADSPA's toggle rule: any value above 0 is on.
    #[test]
    fn switch_is_on_above_zero() {
        for (value, on) in [(0.25, true), (1.0, true), (0.0, false), (-1.0, false)] {
            let mut control = value;
            let mut ports = Ports::<1>::default();
            ports.connect(0, &raw mut control);
            // SAFETY: the test owns `control`, live through the call.
            assert_eq!(unsafe { ports.switch(0, !on) }, on, "{value}");
        }
    }

    #[test]
    fn port_table_keeps_row_order() {
        static PORTS: PortTable<3> = PortTable::new([
            Port::control(c"gain", -12.0, 12.0, 0.0),
            Port::audio_input(c"Input"),
            Port::control_output(c"latency"),
        ]);
        // SAFETY: the test owns these buffers and the instance, live through the call.
        let names = PORTS.names.map(|name| unsafe { CStr::from_ptr(name) });
        assert_eq!(names, [c"gain", c"Input", c"latency"]);
        // ladspa.h: input 0x1, output 0x2, control 0x4, audio 0x8.
        assert_eq!(PORTS.descriptors, [0x5, 0x9, 0x6]);
        // Bounded below 0x1 and above 0x2, default 0 0x200.
        let hint = PORTS.hints[0];
        assert_eq!(
            (hint.hint_descriptor, hint.lower_bound, hint.upper_bound),
            (0x203, -12.0, 12.0)
        );
        assert_eq!(PORTS.hints[1].hint_descriptor, 0);
    }

    #[test]
    fn default_hint_nearest_ladspa_value() {
        // ladspa.h: low and high are the 25% and 75% points of a linear
        // range, middle its midpoint; 0, 1, 100 and 440 are fixed values.
        for (lower, upper, default, hint) in [
            (0.0, 1.0, 0.0, LADSPA_HINT_DEFAULT_0),
            (0.0, 1.0, 1.0, LADSPA_HINT_DEFAULT_1),
            (0.0, 1.0, 0.35, LADSPA_HINT_DEFAULT_LOW),
            (0.0, 1.0, 0.45, LADSPA_HINT_DEFAULT_MIDDLE),
            (0.0, 1.0, 0.7, LADSPA_HINT_DEFAULT_HIGH),
            (40.0, 300.0, 90.0, LADSPA_HINT_DEFAULT_100),
            (1500.0, 8000.0, 4000.0, LADSPA_HINT_DEFAULT_MIDDLE),
            (5.0, 200.0, 10.0, LADSPA_HINT_DEFAULT_MINIMUM),
            (400.0, 1500.0, 1450.0, LADSPA_HINT_DEFAULT_MAXIMUM),
            (200.0, 1000.0, 450.0, LADSPA_HINT_DEFAULT_440),
            (-12.0, 12.0, 0.0, LADSPA_HINT_DEFAULT_0),
            (-12.0, 0.0, -1.0, LADSPA_HINT_DEFAULT_0),
        ] {
            assert_eq!(
                default_hint(lower, upper, default),
                hint,
                "{default} in {lower}..={upper}"
            );
        }
    }

    #[test]
    fn toggle_hints_its_default() {
        // Toggled 0x4 and bounded 0x3, default 1 0x240 or 0 0x200.
        assert_eq!(Port::toggle(c"on", 1.0).hint.hint_descriptor, 0x244);
        assert_eq!(Port::toggle(c"off", 0.0).hint.hint_descriptor, 0x204);
    }

    #[test]
    fn panicking_new_returns_null() {
        // SAFETY: the test owns these buffers and the instance, live through the call.
        assert!(unsafe { instantiate::<Probe, 2>(std::ptr::null(), 8000) }.is_null());
    }

    /// A host asking for a rate outside 8 to 768 kHz gets no instance.
    #[test]
    fn unsupported_rate_returns_null() {
        for (rate, made) in [
            (0, false),
            (7999, false),
            (44100, true),
            (768_000, true),
            (768_001, false),
            (1_000_000, false),
        ] {
            // SAFETY: a null descriptor is allowed; the handle is cleaned up below.
            let handle = unsafe { instantiate::<Probe, 2>(std::ptr::null(), rate) };
            assert_eq!(!handle.is_null(), made, "{rate} Hz");
            if made {
                // SAFETY: `handle` came from `instantiate` and is not used again.
                unsafe { cleanup::<Probe, 2>(handle) };
            }
        }
    }

    #[test]
    fn activate_resets_next_run() {
        // SAFETY: the test owns these buffers and the instance, live through the call.
        let handle = unsafe { instantiate::<Probe, 2>(std::ptr::null(), 48000) };
        // SAFETY: the test owns these buffers and the instance, live through the call.
        unsafe {
            run::<Probe, 2>(handle, 0);
            run::<Probe, 2>(handle, 0);
            activate::<Probe, 2>(handle);
            run::<Probe, 2>(handle, 0);
            run::<Probe, 2>(handle, 0);
        }
        assert_eq!(probe(handle).plugin.resets, [true, false, true, false]);
        // SAFETY: the test owns these buffers and the instance, live through the call.
        unsafe { cleanup::<Probe, 2>(handle) };
    }

    #[test]
    fn panic_fails_instance_to_pass_through() {
        for entry in ["activate", "run"] {
            // SAFETY: the test owns these buffers and the instance, live through the call.
            let handle = unsafe { instantiate::<Probe, 2>(std::ptr::null(), 48000) };
            assert!(!handle.is_null());
            let scratch = tempfile::tempdir().unwrap();
            let dir = scratch.path();
            let file = dir.join("faults/instance");
            probe(handle).fault_file = Some(file.clone());
            let mut input = [0.25_f32, -0.5, 1.0];
            let mut output = [0.0_f32; 3];
            // The host's pointers, taken once: a new borrow of the arrays
            // would invalidate the ones the instance holds.
            let (input_ptr, output_ptr) = (input.as_mut_ptr(), output.as_mut_ptr());
            // SAFETY: the test owns these buffers and the instance, live through the call.
            unsafe {
                connect_port::<Probe, 2>(handle, 0, input_ptr);
                connect_port::<Probe, 2>(handle, 1, output_ptr);
                run::<Probe, 2>(handle, 3);
            }
            assert_eq!(output, [0.5, -1.0, 2.0], "{entry}: healthy run");
            assert!(!file.exists(), "{entry}: fault file of a healthy instance");

            probe(handle).plugin.panic_in = entry;
            // SAFETY: the test owns these buffers and the instance, live through the call.
            unsafe {
                if entry == "activate" {
                    activate::<Probe, 2>(handle);
                }
                run::<Probe, 2>(handle, 3);
            }
            assert!(probe(handle).failed, "{entry}: instance not failed");
            assert_eq!(
                std::fs::read(&file).unwrap(),
                b"unknown",
                "{entry}: fault file"
            );
            assert_eq!(output, input, "{entry}: failing run");

            // SAFETY: the test owns these buffers and the instance, live through the call.
            unsafe {
                input_ptr.cast::<[f32; 3]>().write([0.1, 0.2, 0.3]);
                activate::<Probe, 2>(handle);
                run::<Probe, 2>(handle, 3);
            }
            assert_eq!(output, input, "{entry}: later run");
            let expected_runs = if entry == "run" { 2 } else { 1 };
            assert_eq!(
                probe(handle).plugin.resets.len(),
                expected_runs,
                "{entry}: DSP called"
            );
            // SAFETY: the test owns these buffers and the instance, live through the call.
            unsafe { cleanup::<Probe, 2>(handle) };
            assert!(!file.exists(), "{entry}: fault file left behind");
        }
    }
}
