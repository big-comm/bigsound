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
//! one object alone gets every entry before its next roundtrip ends.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use pipewire as pw;

/// What the connection has read so far.
#[derive(Default)]
struct Reading {
    /// The listener and the bound object, once the registry named it: the
    /// listener first, as it drops before the proxy it hooks into.
    bound: Option<(pw::metadata::MetadataListener, pw::metadata::Metadata)>,
    /// Its subject-0 entries.
    entries: BTreeMap<String, String>,
    /// The roundtrip that ends the reading: the registry's first, then the
    /// one asked after the bind.
    waiting_for: Option<i32>,
    /// The roundtrip asked after the bind is over.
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
    let core = context
        .connect_rc(Some(pw::properties::properties! {
            *pw::keys::APP_NAME => identity.app_name,
            *pw::keys::APP_ID => identity.app_id,
        }))
        .map_err(|error| format!("connecting: {error}"))?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| format!("registry: {error}"))?;
    let reading = Rc::new(RefCell::new(Reading::default()));
    let first = core
        .sync(0)
        .map_err(|error| format!("roundtrip: {error}"))?;
    reading.borrow_mut().waiting_for = Some(first.seq());

    let _registry_listener = bind_when_named(&registry, &reading, name);
    let _core_listeners = end_after_entries(&core, &reading, &mainloop, first.seq());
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

/// Listen on `registry` for the metadata object called `name`, and bind the
/// first one named.
fn bind_when_named(
    registry: &pw::registry::RegistryRc,
    reading: &Rc<RefCell<Reading>>,
    name: &str,
) -> pw::registry::Listener {
    registry
        .add_listener_local()
        .global({
            let reading = reading.clone();
            let registry = registry.clone();
            let name = name.to_owned();
            move |global| {
                let named = global.type_ == pw::types::ObjectType::Metadata
                    && global
                        .props
                        .is_some_and(|props| props.get("metadata.name") == Some(name.as_str()));
                if named && reading.borrow().bound.is_none() {
                    bind(&reading, &registry, global);
                }
            }
        })
        .register()
}

/// Quit `mainloop` once the roundtrip after the bind ends, or after the
/// `first` roundtrip when the registry named no such object; a core error
/// quits it too, recorded in `reading`.
fn end_after_entries(
    core: &pw::core::CoreRc,
    reading: &Rc<RefCell<Reading>>,
    mainloop: &pw::main_loop::MainLoopRc,
    first: i32,
) -> (pw::core::Listener, crate::CoreErrors) {
    let done = core
        .add_listener_local()
        .done({
            let reading = reading.clone();
            let core = core.clone();
            let mainloop = mainloop.clone();
            move |_id, seq| {
                let mut reading = reading.borrow_mut();
                if reading.waiting_for != Some(seq.seq()) {
                    return;
                }
                // The registry has named every object: without this one there
                // is nothing to read, with it one more roundtrip ends after
                // its entries, the bind having held the client until then.
                if reading.bound.is_none() || seq.seq() != first {
                    reading.done = true;
                    mainloop.quit();
                    return;
                }
                match core.sync(0) {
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
            if id == pw::sys::PW_ID_CORE {
                reading.borrow_mut().failed = Some(format!("{message} ({res})"));
                mainloop.quit();
            }
        }
    });
    (done, errors)
}

/// Bind `global`, the object to read, and keep its subject-0 entries.
fn bind(
    reading: &Rc<RefCell<Reading>>,
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
) {
    let metadata = match registry.bind::<pw::metadata::Metadata, _>(global) {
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
    reading.borrow_mut().bound = Some((listener, metadata));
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
