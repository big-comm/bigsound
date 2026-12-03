// SPDX-License-Identifier: GPL-3.0-or-later
//! One metadata object read whole, on a connection of its own.
//!
//! A metadata object belongs to the program that created it (WirePlumber),
//! and every bind asks that program for all its entries. Until it answers,
//! PipeWire's `module-metadata` holds back the binding client and passes the
//! object's changes to binding clients only: a change made meanwhile never
//! reaches a proxy bound earlier, so a long-lived reading such as
//! [`crate::Graph::metadata`] may lag. Nor does a roundtrip prove a bind's
//! entries arrived when the client binds several objects at once: the first
//! answer releases the client for all of them. A connection that binds this
//! one object alone gets every entry before its next roundtrip ends, unless
//! the session manager sets its permissions meanwhile: PipeWire then lets it
//! go on at once. WirePlumber sets [`ADMITTED`] on the connection's client
//! just before it grants the default permissions, so a bind that waited
//! across that change is asked again; a permission manager that grants them
//! later goes unseen.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use pipewire as pw;
use pw::proxy::ProxyT as _;

/// The client property WirePlumber sets on a connection just before the
/// permissions it grants it.
const ADMITTED: &str = "pipewire.access.effective";

/// What the connection has read so far.
#[derive(Default)]
struct Reading {
    /// The id of the metadata object the registry named.
    named: Option<u32>,
    /// The listener and the bound object: the listener first, as it drops
    /// before the proxy it hooks into.
    bound: Option<(pw::metadata::MetadataListener, pw::metadata::Metadata)>,
    /// The bound object's proxy id, which the server names in an error
    /// refusing the bind.
    bound_id: Option<u32>,
    /// The connection's own client object, the same way.
    client: Option<(pw::client::ClientListener, pw::client::Client)>,
    /// Whether the client's properties carried [`ADMITTED`] when last told;
    /// `None` before they were.
    admitted: Option<bool>,
    /// The client was admitted while the bind waited for its entries.
    admitted_meanwhile: bool,
    /// Its subject-0 entries.
    entries: BTreeMap<String, String>,
    /// The roundtrip that ends the reading: the registry's first, then the
    /// one asked after each bind.
    waiting_for: Option<i32>,
    /// The roundtrip asked after the last bind is over.
    done: bool,
    /// What went wrong, if anything.
    failed: Option<String>,
}

/// The subject-0 entries of the metadata object called `name`, as its owner
/// holds them now, writes it took before this call included; `None` when
/// the server has no such object. Blocks, at most `patience`: call it off
/// any main loop. Connects as `identity`.
///
/// # Errors
///
/// The server's own words when it is not there, and when it does not answer
/// within `patience`.
pub fn read_metadata(
    identity: crate::Identity,
    name: &str,
    patience: Duration,
) -> Result<Option<BTreeMap<String, String>>, String> {
    crate::runtime::init_once();
    let mainloop =
        pw::main_loop::MainLoopRc::new(None).map_err(|error| format!("main loop: {error}"))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| format!("context: {error}"))?;
    let core =
        crate::runtime::dial(&context, identity).map_err(|error| format!("PipeWire: {error}"))?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| format!("registry: {error}"))?;
    let reading = Rc::new(RefCell::new(Reading::default()));
    let first = core
        .sync(0)
        .map_err(|error| format!("roundtrip: {error}"))?;
    reading.borrow_mut().waiting_for = Some(first.seq());

    let _registry_listener = find_named(&registry, &reading, name);
    let _core_listeners = end_after_entries(&core, &registry, &reading, &mainloop, first.seq());
    let timed_out = Rc::new(Cell::new(false));
    let timer = mainloop.loop_().add_timer({
        let mainloop = mainloop.clone();
        let timed_out = timed_out.clone();
        move |_| {
            timed_out.set(true);
            mainloop.quit();
        }
    });
    timer
        .update_timer(Some(patience), None)
        .into_result()
        .map_err(|error| format!("timer: {error}"))?;
    mainloop.run();
    outcome(reading.take(), timed_out.get(), patience)
}

/// What `reading` gives once the loop ends: what went wrong, else the
/// entries of the bound object, `None` without one. A reading `patience`
/// cut short is an error, never a part of the entries.
fn outcome(
    mut reading: Reading,
    timed_out: bool,
    patience: Duration,
) -> Result<Option<BTreeMap<String, String>>, String> {
    if let Some(failed) = reading.failed.take() {
        return Err(failed);
    }
    if timed_out && !reading.done {
        return Err(format!(
            "the sound server did not answer within {patience:?}"
        ));
    }
    Ok(reading.bound.is_some().then_some(reading.entries))
}

/// Listen on `registry` for the metadata object called `name`, and keep the
/// first one named.
fn find_named(
    registry: &pw::registry::RegistryRc,
    reading: &Rc<RefCell<Reading>>,
    name: &str,
) -> pw::registry::Listener {
    registry
        .add_listener_local()
        .global({
            let reading = reading.clone();
            let name = name.to_owned();
            move |global| {
                let named = global.type_ == pw::types::ObjectType::Metadata
                    && global
                        .props
                        .is_some_and(|props| props.get("metadata.name") == Some(name.as_str()));
                let mut reading = reading.borrow_mut();
                if named && reading.named.is_none() {
                    reading.named = Some(global.id);
                }
            }
        })
        .register()
}

/// After the `first` roundtrip, bind the object the registry named, and
/// bind it again while the client was admitted meanwhile; quit `mainloop`
/// once a roundtrip after a bind ends without that, or after the first when
/// the registry named no such object. A core error quits it too, recorded
/// in `reading`.
fn end_after_entries(
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    reading: &Rc<RefCell<Reading>>,
    mainloop: &pw::main_loop::MainLoopRc,
    first: i32,
) -> (pw::core::Listener, crate::CoreErrors) {
    let done = core
        .add_listener_local()
        .done({
            let reading = reading.clone();
            let core = core.clone();
            let registry = registry.clone();
            let mainloop = mainloop.clone();
            move |_id, seq| {
                let named = {
                    let mut reading = reading.borrow_mut();
                    if reading.waiting_for != Some(seq.seq()) {
                        return;
                    }
                    let admitted_meanwhile = std::mem::take(&mut reading.admitted_meanwhile);
                    match reading.named {
                        Some(named) if seq.seq() == first || admitted_meanwhile => {
                            reading.bound = None;
                            reading.bound_id = None;
                            reading.entries.clear();
                            named
                        }
                        // The registry has named every object and not this
                        // one, or the bind held the client until its entries
                        // came.
                        _ => {
                            reading.done = true;
                            mainloop.quit();
                            return;
                        }
                    }
                };
                if seq.seq() == first {
                    watch_own_client(&reading, &core, &registry);
                }
                bind(&reading, &registry, named);
                let next = core.sync(0);
                let mut reading = reading.borrow_mut();
                match next {
                    Ok(next) => reading.waiting_for = Some(next.seq()),
                    Err(error) => {
                        reading.failed = Some(format!("roundtrip: {error}"));
                        mainloop.quit();
                    }
                }
            }
        })
        .register();
    let errors = crate::listen_core_errors(core, {
        let reading = reading.clone();
        let mainloop = mainloop.clone();
        move |id, res, message| {
            let mut reading = reading.borrow_mut();
            if id == pw::sys::PW_ID_CORE || reading.bound_id == Some(id) {
                reading.failed = Some(format!("{message} ({res})"));
                mainloop.quit();
            }
        }
    });
    (done, errors)
}

/// Bind the connection's own client object, and follow whether its
/// properties carry [`ADMITTED`].
fn watch_own_client(
    reading: &Rc<RefCell<Reading>>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
) {
    // SAFETY: `core` is connected, the client proxy pw_core_get_client
    // returns lives as long as it does, and pw_proxy_get_bound_id only reads
    // that proxy.
    let id = unsafe {
        pw::sys::pw_proxy_get_bound_id(pw::sys::pw_core_get_client(core.as_raw_ptr()).cast())
    };
    if id == pw::spa::sys::SPA_ID_INVALID {
        reading.borrow_mut().failed = Some("the sound server did not name this connection".into());
        return;
    }
    let global = pw::registry::GlobalObject {
        id,
        permissions: pw::permissions::PermissionFlags::empty(),
        type_: pw::types::ObjectType::Client,
        version: 0,
        props: None::<&pw::spa::utils::dict::DictRef>,
    };
    let client = match registry.bind::<pw::client::Client, _>(&global) {
        Ok(client) => client,
        Err(error) => {
            reading.borrow_mut().failed = Some(format!("binding the connection's client: {error}"));
            return;
        }
    };
    let listener = client
        .add_listener_local()
        .info({
            let reading = reading.clone();
            move |info| {
                let admitted = info
                    .props()
                    .is_some_and(|props| props.get(ADMITTED).is_some());
                let mut reading = reading.borrow_mut();
                reading.admitted_meanwhile |= reading.admitted == Some(false) && admitted;
                reading.admitted = Some(admitted);
            }
        })
        .register();
    reading.borrow_mut().client = Some((listener, client));
}

/// Bind the metadata object `id`, the object to read, and keep its
/// subject-0 entries.
fn bind(reading: &Rc<RefCell<Reading>>, registry: &pw::registry::RegistryRc, id: u32) {
    let global = pw::registry::GlobalObject {
        id,
        permissions: pw::permissions::PermissionFlags::empty(),
        type_: pw::types::ObjectType::Metadata,
        version: 0,
        props: None::<&pw::spa::utils::dict::DictRef>,
    };
    let metadata = match registry.bind::<pw::metadata::Metadata, _>(&global) {
        Ok(metadata) => metadata,
        Err(error) => {
            reading.borrow_mut().failed = Some(format!("binding the metadata: {error}"));
            return;
        }
    };
    let listener = metadata
        .add_listener_local()
        .property({
            let reading = reading.clone();
            move |subject, key, _type, value| {
                if subject != 0 {
                    return 0;
                }
                let entries = &mut reading.borrow_mut().entries;
                match (key, value) {
                    (None, _) => entries.clear(),
                    (Some(key), None) => {
                        entries.remove(key);
                    }
                    (Some(key), Some(value)) => {
                        entries.insert(key.to_owned(), value.to_owned());
                    }
                }
                0
            }
        })
        .register();
    let mut reading = reading.borrow_mut();
    reading.bound_id = Some(metadata.upcast_ref().id());
    reading.bound = Some((listener, metadata));
}

/// The device name in a default-device metadata value such as
/// `{"name":"alsa_output…"}`, or `None` when the value names none.
///
/// The value is SPA JSON, not JSON: the colon is optional there, and
/// WirePlumber restores a chosen device as `{ "name""alsa_output…" }`, which a
/// JSON parser refuses whole. So the key is found by hand and only the string
/// after it is read as JSON, escapes included.
#[must_use]
pub fn metadata_name(value: &str) -> Option<String> {
    let (_, rest) = value.split_once("\"name\"")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    serde_json::Deserializer::from_str(rest)
        .into_iter::<String>()
        .next()?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, Duration, Reading, metadata_name, outcome};

    /// Entries read before the time ran out are no answer; a reading that
    /// ended in time without the object is none.
    #[test]
    fn timed_out_reading_is_no_answer() {
        let partial = || Reading {
            entries: BTreeMap::from([("key".to_owned(), "value".to_owned())]),
            ..Reading::default()
        };
        let patience = Duration::from_secs(5);
        assert!(outcome(partial(), true, patience).is_err());
        let ended = Reading {
            done: true,
            ..partial()
        };
        assert_eq!(outcome(ended, true, patience), Ok(None));
        let failed = Reading {
            failed: Some("refused".to_owned()),
            done: true,
            ..partial()
        };
        assert_eq!(outcome(failed, false, patience), Err("refused".to_owned()));
    }

    /// The default keys as WirePlumber writes them, in SPA JSON: the colon is
    /// optional, as in `pw-metadata`'s print of a choice WirePlumber restored
    /// at boot, and a name keeps JSON's escapes. One cut short is no name.
    #[test]
    fn default_name_from_metadata() {
        let cases = [
            (
                r#"{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}"#,
                Some("alsa_output.pci-0000_00_1f.3.analog-stereo"),
            ),
            (
                r#"{ "name""alsa_input.usb-Sonix.analog-stereo" }"#,
                Some("alsa_input.usb-Sonix.analog-stereo"),
            ),
            (r#"{ "name": "a\"b" }"#, Some("a\"b")),
            (r#"{"name":"a\",\"name\":\"b"}"#, Some(r#"a","name":"b"#)),
            (r#"{"name":"back\\slash"}"#, Some("back\\slash")),
            (r#"{"name":"tab\there"}"#, Some("tab\there")),
            (r#"{ "name": "aé😀" }"#, Some("aé😀")),
            (r#"{ "name": "a\u00e9\ud83d\ude00" }"#, Some("aé😀")),
            (r#"{"name":"cut"#, None),
            (r#"{"other":"x"}"#, None),
        ];
        for (value, name) in cases {
            assert_eq!(metadata_name(value).as_deref(), name, "{value}");
        }
    }
}
