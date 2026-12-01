// SPDX-License-Identifier: GPL-3.0-or-later
//! The SPA pod shapes every param in this crate is written in and read from.

use pipewire::spa;
use spa::pod::{Value, ValueArray};

use crate::route::Availability;

pub(crate) fn property(key: u32, value: Value) -> spa::pod::Property {
    spa::pod::Property {
        key,
        flags: spa::pod::PropertyFlags::empty(),
        value,
    }
}

pub(crate) fn serialize(value: &Value) -> Result<Vec<u8>, String> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), value)
        .map(|(bytes, _)| bytes.into_inner())
        .map_err(|error| format!("{error}"))
}

pub(crate) fn as_int(value: &Value) -> Option<i32> {
    match value {
        Value::Int(number) => Some(*number),
        _ => None,
    }
}

/// The numbers inside a `profiles` or `devices` array. Absent or of another
/// shape reads as empty, which the callers treat as "the card did not say".
pub(crate) fn as_ints(value: &Value) -> Vec<i32> {
    match value {
        Value::ValueArray(ValueArray::Int(numbers)) => numbers.clone(),
        // A card with one entry sends a bare Int rather than an array of one,
        // and dropping it would lose the profile-device number a write needs.
        Value::Int(number) => vec![*number],
        _ => Vec::new(),
    }
}

pub(crate) fn as_availability(value: &Value) -> Availability {
    match value {
        Value::Id(id) => match id.0 {
            spa::sys::SPA_PARAM_AVAILABILITY_yes => Availability::Yes,
            spa::sys::SPA_PARAM_AVAILABILITY_no => Availability::No,
            _ => Availability::Unknown,
        },
        _ => Availability::Unknown,
    }
}
