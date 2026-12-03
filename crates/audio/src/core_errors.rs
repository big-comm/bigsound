// SPDX-License-Identifier: GPL-3.0-or-later
//! The core's `error` event, heard without `pipewire-rs`'s listener: its
//! callback dereferences the message, and PipeWire sends none when a node
//! fails without a reason (a microphone that cannot start). The `unsafe`
//! stays here.

use std::borrow::Cow;
use std::ffi::{CStr, c_char, c_void};
use std::io;

use pipewire as pw;
use pw::spa::sys as spa_sys;
use pw::sys as pw_sys;

type Callback = Box<dyn Fn(u32, i32, &str)>;

/// Hears the core's errors until dropped, and keeps the core alive until
/// then: the hook is linked into it.
#[must_use = "the errors are heard only while this lives"]
pub struct CoreErrors {
    hook: Box<spa_sys::spa_hook>,
    // Read through the hook's user data, freed only after the hook is removed.
    _callback: Box<Callback>,
    // Released after `drop` removed the hook.
    _core: pw::core::CoreRc,
}

impl Drop for CoreErrors {
    fn drop(&mut self) {
        // A core without `add_listener` left the hook unlinked.
        if !self.hook.link.next.is_null() {
            pw::spa::utils::hook::remove(*self.hook);
        }
    }
}

/// Call `on_error(id, res, message)` for each error the server reports on
/// `core`; an error sent without a message gets the text of `res`.
#[must_use = "the errors are heard only while the listener lives"]
pub fn listen_core_errors(
    core: &pw::core::CoreRc,
    on_error: impl Fn(u32, i32, &str) + 'static,
) -> CoreErrors {
    let callback: Box<Callback> = Box::new(Box::new(on_error));
    // SAFETY: an all-zero hook is the unlinked state `add_listener` expects.
    let mut hook: Box<spa_sys::spa_hook> = Box::new(unsafe { std::mem::zeroed() });
    let user_data: *mut c_void = std::ptr::from_ref::<Callback>(&callback).cast_mut().cast();
    // SAFETY: `core` is a live proxy whose interface carries `pw_core_methods`;
    // the hook and the callback are boxed, so they keep their addresses, and
    // `CoreErrors` removes the hook before either is freed. The events run
    // only inside the loop, on this thread.
    unsafe {
        let interface = core.as_raw_ptr().cast::<spa_sys::spa_interface>();
        let methods = (*interface).cb.funcs.cast::<pw_sys::pw_core_methods>();
        if let Some(add_listener) = (*methods).add_listener {
            add_listener(
                (*interface).cb.data,
                &raw mut *hook,
                &CORE_EVENTS,
                user_data,
            );
        }
    }
    CoreErrors {
        hook,
        _callback: callback,
        _core: core.clone(),
    }
}

static CORE_EVENTS: pw_sys::pw_core_events = pw_sys::pw_core_events {
    version: pw_sys::PW_VERSION_CORE_EVENTS,
    info: None,
    done: None,
    ping: None,
    error: Some(on_error),
    remove_id: None,
    bound_id: None,
    add_mem: None,
    remove_mem: None,
    bound_props: None,
};

/// # Safety
/// `user_data` is the `Callback` given to `add_listener`, and `message` is
/// null or a terminated string, both alive for the call.
unsafe extern "C" fn on_error(
    user_data: *mut c_void,
    id: u32,
    _seq: i32,
    res: i32,
    message: *const c_char,
) {
    // SAFETY: the caller's contract.
    let callback = unsafe { &*user_data.cast::<Callback>() };
    let message = if message.is_null() {
        Cow::Owned(io::Error::from_raw_os_error(res.saturating_neg()).to_string())
    } else {
        // SAFETY: the caller's contract.
        unsafe { CStr::from_ptr(message) }.to_string_lossy()
    };
    callback(id, res, &message);
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn heard(message: *const c_char) -> (u32, i32, String) {
        let seen = Rc::new(RefCell::new(None));
        let callback: Callback = Box::new({
            let seen = seen.clone();
            move |id, res, message: &str| *seen.borrow_mut() = Some((id, res, message.to_owned()))
        });
        let user_data: *mut c_void = std::ptr::from_ref(&callback).cast_mut().cast();
        // SAFETY: `callback` and `message` outlive the call.
        unsafe { on_error(user_data, 7, 0, -95, message) };
        seen.take().expect("the callback ran")
    }

    #[test]
    fn an_error_without_a_message_gets_the_text_of_its_code() {
        let (id, res, message) = heard(std::ptr::null());
        assert_eq!((id, res), (7, -95));
        assert_eq!(message, io::Error::from_raw_os_error(95).to_string());
    }

    #[test]
    fn an_error_keeps_its_message() {
        assert_eq!(heard(c"Start error".as_ptr()).2, "Start error");
    }
}
