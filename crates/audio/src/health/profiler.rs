// SPDX-License-Identifier: GPL-3.0-or-later
//! The FFI adapter onto PipeWire's Profiler, which `pipewire-rs` does not
//! wrap: one short connection per window, on the caller's worker thread,
//! with the registry read beside it for the names a person recognizes. The
//! `unsafe` stays here; what leaves is plain data.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::rc::Rc;
use std::time::Duration;

use pipewire as pw;
use pw::spa::sys as spa_sys;
use pw::sys as pw_sys;

use super::{Cycle, Health, Names};

/// Stop collecting past this many cycles: a five-second window at a 21 ms
/// quantum is about 230 per driver, and this bounds what a server gone
/// wrong can make this process hold.
const CEILING: usize = 8_000;

/// Ends a running [`watch`] early, from any thread.
#[derive(Clone)]
pub struct StopWatching(pw::channel::Sender<()>);

impl StopWatching {
    /// Ask the watch to end now; it hands back what it saw so far. A watch
    /// that already ended is not affected.
    pub fn stop(&self) {
        // The receiver is gone once the watch ended, which is what stop asks.
        let _ = self.0.send(());
    }
}

/// What [`watch`] listens to for [`StopWatching::stop`].
pub struct StopSignal(pw::channel::Receiver<()>);

/// A stop for one [`watch`], and the signal the watch takes.
#[must_use]
pub fn stopper() -> (StopWatching, StopSignal) {
    let (sender, receiver) = pw::channel::channel();
    (StopWatching(sender), StopSignal(receiver))
}

/// Watch the graph's timings for `window`, or until `stop` comes, then close
/// the connection and fold what was seen into a [`Health`].
///
/// Blocks for the window: call it from a worker thread.
///
/// # Errors
///
/// The server cannot be reached, goes away during the window, or publishes
/// no Profiler.
pub fn watch(window: Duration, stop: StopSignal) -> Result<Health, String> {
    crate::runtime::init_once();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(|error| error.to_string())?;
    let context =
        pw::context::ContextRc::new(&main_loop, None).map_err(|error| error.to_string())?;

    // Without this module in the client's context, binding the Profiler
    // gives a null proxy; `pw-top` loads it too.
    // SAFETY: a terminated literal name, null for "no arguments", and a
    // module owned by the context, which outlives every use here.
    unsafe {
        pw_sys::pw_context_load_module(
            context.as_raw_ptr(),
            c"libpipewire-module-profiler".as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
    }
    let core = context
        .connect_rc(None)
        .map_err(|error| error.to_string())?;
    // A server that goes away mid-window leaves cycles that end before it;
    // they are no measurement of the window.
    let lost = Rc::new(Cell::new(None));
    let _errors = crate::listen_core_errors(&core, {
        let lost = lost.clone();
        let quit = main_loop.clone();
        move |id, res, message| {
            if id == pw_sys::PW_ID_CORE && res != -crate::runtime::NO_SUCH_OBJECT {
                lost.set(Some(format!("{message} ({res})")));
                quit.quit();
            }
        }
    });

    let mut state = Box::new(State {
        registry: std::ptr::null_mut(),
        profiler: std::ptr::null_mut(),
        // SAFETY: `spa_hook` is plain C data whose all-zero value is the
        // unlinked hook `add_listener` expects.
        registry_hook: unsafe { std::mem::zeroed() },
        // SAFETY: as for `registry_hook`.
        profiler_hook: unsafe { std::mem::zeroed() },
        cycles: Vec::new(),
        names: Names::default(),
    });
    // SAFETY: `state` is boxed, never moved and outlives the loop run below,
    // and the core outlives the registry.
    unsafe { listen_to_registry(&core, &mut state)? };

    // The deadline and the stop live inside the loop: quitting a PipeWire
    // loop from another thread is not something it is prepared for.
    let quit = main_loop.clone();
    let timer = main_loop.loop_().add_timer(move |_| quit.quit());
    timer
        .update_timer(Some(window), None)
        .into_result()
        .map_err(|error| error.to_string())?;
    let quit = main_loop.clone();
    let _stop = stop.0.attach(main_loop.loop_(), move |()| quit.quit());
    main_loop.run();

    // SAFETY: both proxies were made above and are destroyed once, before
    // the core that owns them drops at the end of this scope; destroying the
    // profiler unlinks the hook inside `state`, which is still alive.
    unsafe {
        if !state.profiler.is_null() {
            pw_sys::pw_proxy_destroy(state.profiler);
        }
        if !state.registry.is_null() {
            pw_sys::pw_proxy_destroy(state.registry.cast());
        }
    }
    if let Some(lost) = lost.take() {
        return Err(format!("the sound server went away: {lost}"));
    }
    if state.profiler.is_null() {
        return Err(String::from("this sound server is not reporting timings"));
    }
    Ok(super::summarize(&state.cycles, window, &state.names))
}

/// Ask `core` for its registry and hear its globals into `state`.
///
/// # Safety
/// `state` stays at its address, alive, until the registry and the profiler
/// it binds are destroyed.
unsafe fn listen_to_registry(core: &pw::core::CoreRc, state: &mut State) -> Result<(), String> {
    let user_data: *mut c_void = (&raw mut *state).cast();
    // SAFETY: the caller's contract; the callbacks run only inside the loop,
    // on this thread.
    unsafe {
        let interface = core.as_raw_ptr().cast::<spa_sys::spa_interface>();
        let methods = (*interface).cb.funcs.cast::<pw_sys::pw_core_methods>();
        let get_registry = (*methods)
            .get_registry
            .ok_or("no registry on this server")?;
        state.registry = get_registry((*interface).cb.data, pw_sys::PW_VERSION_REGISTRY, 0);
        if state.registry.is_null() {
            return Err(String::from("the sound server refused a registry"));
        }
        let registry = state.registry.cast::<spa_sys::spa_interface>();
        let methods = (*registry).cb.funcs.cast::<pw_sys::pw_registry_methods>();
        let add_listener = (*methods)
            .add_listener
            .ok_or("this server's registry takes no listener")?;
        add_listener(
            (*registry).cb.data,
            &raw mut state.registry_hook,
            &REGISTRY_EVENTS,
            user_data,
        );
    }
    Ok(())
}

/// What the callbacks share, boxed for one window and never moved.
struct State {
    registry: *mut pw_sys::pw_registry,
    profiler: *mut pw_sys::pw_proxy,
    registry_hook: spa_sys::spa_hook,
    profiler_hook: spa_sys::spa_hook,
    cycles: Vec<Cycle>,
    names: Names,
}

static REGISTRY_EVENTS: pw_sys::pw_registry_events = pw_sys::pw_registry_events {
    version: pw_sys::PW_VERSION_REGISTRY_EVENTS,
    global: Some(on_global),
    global_remove: None,
};

static PROFILER_EVENTS: pw_sys::pw_profiler_events = pw_sys::pw_profiler_events {
    version: pw_sys::PW_VERSION_PROFILER_EVENTS,
    profile: Some(on_profile),
};

/// A new object: a node's words, or the Profiler, bound once.
///
/// # Safety
/// Called by the loop with the `user_data` given to `add_listener`.
unsafe extern "C" fn on_global(
    user_data: *mut c_void,
    id: u32,
    _permissions: u32,
    kind: *const c_char,
    version: u32,
    props: *const spa_sys::spa_dict,
) {
    // SAFETY: `user_data` is the boxed `State`, alive for the loop; `kind`
    // and `props` are the registry's, valid for this call.
    unsafe {
        let state = &mut *user_data.cast::<State>();
        let Ok(kind_name) = CStr::from_ptr(kind).to_str() else {
            return;
        };
        if kind_name == "PipeWire:Interface:Node" {
            let readable = [
                *pw::keys::NODE_DESCRIPTION,
                *pw::keys::APP_NAME,
                *pw::keys::MEDIA_NAME,
                *pw::keys::NODE_NICK,
                *pw::keys::NODE_NAME,
            ];
            if let Some(words) = property(props, &readable) {
                state.names.words.insert(id, words);
            }
            if property(props, &[*pw::keys::DEVICE_API]).as_deref() == Some("bluez5") {
                state.names.bluetooth.insert(id);
            }
            return;
        }
        // A second listener would count every cycle twice.
        if kind_name != "PipeWire:Interface:Profiler" || !state.profiler.is_null() {
            return;
        }
        let registry = state.registry.cast::<spa_sys::spa_interface>();
        let methods = (*registry).cb.funcs.cast::<pw_sys::pw_registry_methods>();
        let Some(bind) = (*methods).bind else {
            return;
        };
        // A client asking for a version the server lacks is disconnected.
        let wanted = version.min(pw_sys::PW_VERSION_PROFILER);
        let proxy = bind((*registry).cb.data, id, kind, wanted, 0).cast::<pw_sys::pw_proxy>();
        if proxy.is_null() {
            return;
        }
        pw_sys::pw_proxy_add_object_listener(
            proxy,
            &raw mut state.profiler_hook,
            (&raw const PROFILER_EVENTS).cast(),
            user_data,
        );
        state.profiler = proxy;
    }
}

/// One profiler message arrived.
///
/// # Safety
/// Called by the loop with the `user_data` given to
/// `pw_proxy_add_object_listener` and a POD the server owns for the call.
unsafe extern "C" fn on_profile(user_data: *mut c_void, pod: *const spa_sys::spa_pod) {
    // SAFETY: as the function's contract states; the POD's header gives its
    // own length, and the bytes are read here and not kept.
    unsafe {
        let state = &mut *user_data.cast::<State>();
        if pod.is_null() || state.cycles.len() >= CEILING {
            return;
        }
        let length = 8 + (*pod).size as usize;
        let bytes = std::slice::from_raw_parts(pod.cast::<u8>(), length);
        state.cycles.extend(super::cycles_from(bytes));
    }
}

/// The first of `keys` with a value in `props`: for a node's words, what the
/// device calls itself, the program, what it plays, then the graph's name.
///
/// # Safety
/// `props` is null or the dictionary the registry handed to the callback,
/// valid for that call.
unsafe fn property(props: *const spa_sys::spa_dict, keys: &[&str]) -> Option<String> {
    // SAFETY: a non-null registry dictionary with non-null `items` holds
    // `n_items` items whose keys are NUL-terminated strings and whose values
    // are null or NUL-terminated, valid for this call.
    unsafe {
        if props.is_null() || (*props).items.is_null() {
            return None;
        }
        let items = std::slice::from_raw_parts((*props).items, (*props).n_items as usize);
        keys.iter().find_map(|wanted| {
            items.iter().find_map(|item| {
                if item.key.is_null() || item.value.is_null() {
                    return None;
                }
                let key = CStr::from_ptr(item.key).to_str().ok()?;
                (key == *wanted)
                    .then(|| CStr::from_ptr(item.value).to_str().ok())
                    .flatten()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
        })
    }
}
