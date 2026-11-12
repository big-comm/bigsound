//! Head-related impulse responses from a SOFA file (AES69,
//! SimpleFreeFieldHRIR), read with libmysofa: its checks, resampling to
//! [`hrir::RATE`] and its lookup with interpolation between the measured
//! directions.
use crate::hrir;
use std::ffi::{c_char, c_float, c_int, c_uint, c_void};
use std::ptr::NonNull;

/// The longest measurement accepted, in samples at the file's rate.
const TAPS_LIMIT: u32 = 1 << 16;
/// Directions accepted; libmysofa's neighbourhood search grows with them.
const MEASUREMENTS_LIMIT: u32 = 100_000;
const RATES: std::ops::RangeInclusive<f32> = 8000.0..=384_000.0;
/// The longest delay accepted, in seconds.
const DELAY_LIMIT: f32 = 0.05;
/// Samples of all measurements once resampled: libmysofa sizes that buffer
/// in 32-bit arithmetic.
const RESAMPLED_LIMIT: u64 = 1 << 26;

#[repr(C)]
struct Array {
    values: *mut c_float,
    elements: c_uint,
    attributes: *mut c_void,
}

/// `struct MYSOFA_HRTF` of mysofa.h.
#[repr(C)]
struct Hrtf {
    i: c_uint,
    c: c_uint,
    r: c_uint,
    e: c_uint,
    n: c_uint,
    m: c_uint,
    listener_position: Array,
    receiver_position: Array,
    source_position: Array,
    emitter_position: Array,
    listener_up: Array,
    listener_view: Array,
    data_ir: Array,
    data_sampling_rate: Array,
    data_delay: Array,
    attributes: *mut c_void,
    variables: *mut c_void,
}

/// `struct MYSOFA_LOOKUP` of mysofa.h.
#[repr(C)]
struct Lookup {
    kdtree: *mut c_void,
    radius_min: c_float,
    radius_max: c_float,
    theta_min: c_float,
    theta_max: c_float,
    phi_min: c_float,
    phi_max: c_float,
}

/// `struct MYSOFA_EASY` of mysofa.h: `mysofa_close` frees each member that
/// is set, then the struct itself with `free`.
#[repr(C)]
struct Easy {
    hrtf: *mut Hrtf,
    lookup: *mut Lookup,
    neighborhood: *mut c_void,
    fir: *mut c_float,
}

const MYSOFA_OK: c_int = 0;
const MYSOFA_NO_MEMORY: c_int = 10002;
const MYSOFA_INVALID_ATTRIBUTES: c_int = 10004;
const MYSOFA_DEFAULT_NEIGH_STEP_ANGLE: c_float = 0.5;
const MYSOFA_DEFAULT_NEIGH_STEP_RADIUS: c_float = 0.01;

#[link(name = "mysofa")]
extern "C" {
    fn mysofa_load_data(data: *const c_char, size: usize, err: *mut c_int) -> *mut Hrtf;
    fn mysofa_check(hrtf: *mut Hrtf) -> c_int;
    fn mysofa_resample(hrtf: *mut Hrtf, samplerate: c_float) -> c_int;
    fn mysofa_tocartesian(hrtf: *mut Hrtf);
    fn mysofa_lookup_init(hrtf: *mut Hrtf) -> *mut Lookup;
    fn mysofa_neighborhood_init_withstepdefine(
        hrtf: *mut Hrtf,
        lookup: *mut Lookup,
        neighbor_angle_step: c_float,
        neighbor_radius_step: c_float,
    ) -> *mut c_void;
    fn mysofa_getfilter_float(
        easy: *mut Easy,
        x: c_float,
        y: c_float,
        z: c_float,
        ir_left: *mut c_float,
        ir_right: *mut c_float,
        delay_left: *mut c_float,
        delay_right: *mut c_float,
    );
    fn mysofa_close(easy: *mut Easy);
}

/// An open SOFA file, at [`hrir::RATE`].
pub struct Sofa {
    easy: NonNull<Easy>,
}

impl Drop for Sofa {
    fn drop(&mut self) {
        // SAFETY: `easy` came from calloc in `open` and holds only members
        // libmysofa allocated or null, which is what mysofa_close frees.
        unsafe { mysofa_close(self.easy.as_ptr()) }
    }
}

/// Why libmysofa refused a file, in the words the person reads.
fn refusal(code: c_int) -> String {
    match code {
        MYSOFA_NO_MEMORY => "the file is too large to read".into(),
        MYSOFA_INVALID_ATTRIBUTES => {
            "the file holds no head-related impulse responses (SOFA convention \
             SimpleFreeFieldHRIR, data type FIR)"
                .into()
        }
        10005..=10014 => format!(
            "the file's layout is not supported: it needs two ears, one source per \
             measurement and one sampling rate (libmysofa error {code})"
        ),
        _ => format!("the file is damaged or is not a SOFA file (libmysofa error {code})"),
    }
}

impl Sofa {
    /// Read the SOFA file `bytes`, or say why it cannot be used.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        // SAFETY: a zeroed MYSOFA_EASY is the empty state mysofa_close
        // accepts; calloc pairs with the free it ends with.
        let easy = unsafe { libc::calloc(1, std::mem::size_of::<Easy>()) }.cast::<Easy>();
        let sofa = Sofa {
            easy: NonNull::new(easy).ok_or("out of memory")?,
        };
        let mut code = MYSOFA_OK;
        // SAFETY: libmysofa reads `bytes.len()` bytes from `bytes`, which
        // outlive the call, and copies what it keeps.
        let hrtf = unsafe { mysofa_load_data(bytes.as_ptr().cast(), bytes.len(), &mut code) };
        if hrtf.is_null() {
            return Err(refusal(if code == MYSOFA_OK { 10000 } else { code }));
        }
        // SAFETY: `easy` is valid and owned by `sofa`, which frees `hrtf`
        // with it from here on.
        unsafe { (*easy).hrtf = hrtf };
        // SAFETY: `hrtf` is the structure mysofa_load_data returned; the
        // checks below read only arrays whose length they verify first.
        unsafe {
            let code = mysofa_check(hrtf);
            if code != MYSOFA_OK {
                return Err(refusal(code));
            }
            check_layout(&*hrtf)?;
            let code = mysofa_resample(hrtf, hrir::RATE as c_float);
            if code != MYSOFA_OK {
                return Err(refusal(code));
            }
            mysofa_tocartesian(hrtf);
            if (*hrtf).source_position.elements != 3 * (*hrtf).m {
                return Err(refusal(10000));
            }
            let lookup = mysofa_lookup_init(hrtf);
            (*easy).lookup = lookup;
            if lookup.is_null() {
                return Err(refusal(-1));
            }
            let neighborhood = mysofa_neighborhood_init_withstepdefine(
                hrtf,
                lookup,
                MYSOFA_DEFAULT_NEIGH_STEP_ANGLE,
                MYSOFA_DEFAULT_NEIGH_STEP_RADIUS,
            );
            (*easy).neighborhood = neighborhood;
            if neighborhood.is_null() {
                return Err(refusal(MYSOFA_NO_MEMORY));
            }
            let fir = libc::malloc((*hrtf).n as usize * 2 * std::mem::size_of::<c_float>());
            (*easy).fir = fir.cast();
            if fir.is_null() {
                return Err(refusal(MYSOFA_NO_MEMORY));
            }
        }
        Ok(sofa)
    }

    /// The impulse responses of the left and right ear for a source at
    /// `azimuth` degrees (counter-clockwise from the front) on the horizon,
    /// as far away as the farthest measurement, each delayed by the file's
    /// delay rounded to whole samples.
    pub fn ears(&self, azimuth: f64) -> Result<[Vec<f64>; 2], String> {
        let easy = self.easy.as_ptr();
        // SAFETY: `open` set every member of `easy`; `fir` and the buffers
        // below hold the `n` samples per ear libmysofa writes.
        unsafe {
            let hrtf = &*(*easy).hrtf;
            let radius = (*(*easy).lookup).radius_max;
            let taps = hrtf.n as usize;
            let (mut left, mut right) = (vec![0.0f32; taps], vec![0.0f32; taps]);
            let (mut delay_left, mut delay_right) = (0.0f32, 0.0f32);
            let angle = azimuth.to_radians();
            mysofa_getfilter_float(
                easy,
                (angle.cos() * f64::from(radius)) as c_float,
                (angle.sin() * f64::from(radius)) as c_float,
                0.0,
                left.as_mut_ptr(),
                right.as_mut_ptr(),
                &mut delay_left,
                &mut delay_right,
            );
            let delayed = |ir: Vec<f32>, delay: f32| -> Result<Vec<f64>, String> {
                if !delay.is_finite() || ir.iter().any(|x| !x.is_finite()) {
                    return Err("the file holds values that are not numbers".into());
                }
                let lead = delay.max(0.0).round() as usize;
                Ok(std::iter::repeat_n(0.0, lead)
                    .chain(ir.into_iter().map(f64::from))
                    .collect())
            };
            Ok([delayed(left, delay_left)?, delayed(right, delay_right)?])
        }
    }
}

/// Refuse what libmysofa leaves to its callers: rates, lengths and counts
/// it would allocate for without bound, delay arrays it indexes by
/// measurement, and values that are not numbers.
fn check_layout(hrtf: &Hrtf) -> Result<(), String> {
    let slice = |array: &Array| -> &[c_float] {
        if array.values.is_null() {
            &[]
        } else {
            // SAFETY: libmysofa allocates `elements` floats at `values`.
            unsafe { std::slice::from_raw_parts(array.values, array.elements as usize) }
        }
    };
    let rate = match slice(&hrtf.data_sampling_rate) {
        [rate] if RATES.contains(rate) => *rate,
        [rate] => return Err(format!("the sampling rate {rate} Hz is not supported")),
        _ => return Err("the file holds more than one sampling rate".into()),
    };
    if !(1..=TAPS_LIMIT).contains(&hrtf.n) {
        return Err(format!(
            "the measurements are {} samples long; at most {TAPS_LIMIT} are supported",
            hrtf.n
        ));
    }
    if hrtf.m > MEASUREMENTS_LIMIT {
        return Err(format!(
            "the file holds {} measurements; at most {MEASUREMENTS_LIMIT} are supported",
            hrtf.m
        ));
    }
    let resampled = (f64::from(hrtf.n) * f64::from(hrir::RATE) / f64::from(rate)).ceil() as u64;
    if u64::from(hrtf.r) * u64::from(hrtf.m) * resampled.max(u64::from(hrtf.n)) > RESAMPLED_LIMIT {
        return Err("the file holds too many samples to read".into());
    }
    let ir = slice(&hrtf.data_ir);
    if ir.len() as u64 != u64::from(hrtf.r) * u64::from(hrtf.m) * u64::from(hrtf.n) {
        return Err(refusal(10000));
    }
    let delays = slice(&hrtf.data_delay);
    if delays.len() != hrtf.r as usize
        && delays.len() as u64 != u64::from(hrtf.r) * u64::from(hrtf.m)
    {
        return Err(refusal(10000));
    }
    if slice(&hrtf.source_position).len() as u64 != 3 * u64::from(hrtf.m) {
        return Err(refusal(10000));
    }
    let finite = |values: &[c_float]| values.iter().all(|v| v.is_finite());
    if !finite(ir) || !finite(slice(&hrtf.source_position)) {
        return Err("the file holds values that are not numbers".into());
    }
    if delays
        .iter()
        .any(|delay| !(0.0..=DELAY_LIMIT * rate).contains(delay))
    {
        return Err("the file holds delays that are negative or longer than 50 ms".into());
    }
    Ok(())
}
