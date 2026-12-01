// SPDX-License-Identifier: GPL-3.0-or-later
//! The graph's health: its timings, as PipeWire's Profiler sends them, read
//! over a few seconds and folded into what was late and why. A follower's
//! interruption (a block begun and not finished in time) and a driver's (the
//! graph late as a whole) are opposite advice. Collection runs only while [`watch`] does.
//!
//! Derived from BigDesktop's Sound Center (GPL-3.0-or-later); the bytes are
//! read with libspa's own reader, as every other param of this crate is.

mod profiler;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use pipewire::spa;
use spa::pod::Value;

pub use profiler::{StopSignal, StopWatching, stopper, watch};

/// One node's part of one cycle, in the units the server sent.
#[derive(Clone, Debug, Default, PartialEq)]
struct Block {
    id: u32,
    name: String,
    /// When the node was told the cycle had begun, in nanoseconds on the
    /// graph's clock.
    signal: i64,
    /// When it actually woke.
    awake: i64,
    /// When it finished its block.
    finish: i64,
    /// The server's running count, not a delta.
    xruns: u32,
}

/// One cycle of one driver's graph, as the Profiler reported it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Cycle {
    /// The driver's running interruption count.
    xruns: u32,
    /// The graph's load over the shortest of the server's three averages.
    load: f32,
    /// Frames this cycle carried: `QUANT` in `pw-top`.
    quantum: i64,
    /// Frames per second: `RATE`.
    rate: u32,
    /// Absent when the graph had no driver block this cycle, which is not a
    /// driver at zero.
    driver: Option<Block>,
    followers: Vec<Block>,
}

/// The cycles in one profiler message: a struct holding an object per
/// driver, or a bare object. Empty for anything that is not one, which
/// [`summarize`] never reads as a healthy cycle.
fn cycles_from(bytes: &[u8]) -> Vec<Cycle> {
    let Ok((_, value)) = spa::pod::deserialize::PodDeserializer::deserialize_any_from(bytes) else {
        return Vec::new();
    };
    let objects = match value {
        Value::Struct(fields) => fields,
        object @ Value::Object(_) => vec![object],
        _ => return Vec::new(),
    };
    objects
        .iter()
        .filter_map(|object| match object {
            Value::Object(object) if object.type_ == spa::sys::SPA_TYPE_OBJECT_Profiler => {
                cycle_from(&object.properties)
            }
            _ => None,
        })
        .collect()
}

fn as_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Long(number) => Some(*number),
        _ => None,
    }
}

fn as_count(value: Option<&Value>) -> u32 {
    match value {
        Some(Value::Int(number)) => u32::try_from(*number).unwrap_or(0),
        _ => 0,
    }
}

/// One profiler object's properties, `None` when it holds none of the four
/// this reads: info, clock, driver block, follower block.
fn cycle_from(properties: &[spa::pod::Property]) -> Option<Cycle> {
    let mut cycle = Cycle::default();
    let mut seen = false;
    for property in properties {
        let Value::Struct(fields) = &property.value else {
            continue;
        };
        match property.key {
            spa::sys::SPA_PROFILER_info => {
                seen = true;
                // Counter, three CPU loads, then the interruption count.
                if let Some(Value::Float(load)) = fields.get(1) {
                    cycle.load = *load;
                }
                cycle.xruns = as_count(fields.get(4));
            }
            spa::sys::SPA_PROFILER_clock => {
                seen = true;
                // Flags, id, name, nsec, rate, position, then the duration.
                if let Some(Value::Fraction(rate)) = fields.get(4) {
                    cycle.rate = rate.denom;
                }
                cycle.quantum = as_i64(fields.get(6)).unwrap_or_default();
            }
            spa::sys::SPA_PROFILER_driverBlock => {
                seen = true;
                cycle.driver = block_from(fields);
            }
            spa::sys::SPA_PROFILER_followerBlock => {
                seen = true;
                cycle.followers.extend(block_from(fields));
            }
            _ => {}
        }
    }
    seen.then_some(cycle)
}

/// A driver block and a follower block have the same fields: id, name,
/// previous signal, signal, awake, finish, status, latency, interruptions.
fn block_from(fields: &[Value]) -> Option<Block> {
    let Value::Int(id) = fields.first()? else {
        return None;
    };
    let Value::String(name) = fields.get(1)? else {
        return None;
    };
    Some(Block {
        id: u32::try_from(*id).ok()?,
        name: name.trim_end_matches('\0').to_owned(),
        signal: as_i64(fields.get(3))?,
        awake: as_i64(fields.get(4))?,
        finish: as_i64(fields.get(5))?,
        xruns: as_count(fields.get(8)),
    })
}

/// What the registry says of the nodes a window saw.
#[derive(Default)]
struct Names {
    /// The words a person would use for each node, by id.
    words: HashMap<u32, String>,
    /// The nodes whose `device.api` is `bluez5`.
    bluetooth: HashSet<u32>,
}

/// The seconds one cycle was allowed, `QUANT / RATE`; `None` when either is
/// missing.
fn period_seconds(quantum: i64, rate: u32) -> Option<f64> {
    (quantum > 0 && rate > 0).then(|| quantum as f64 / f64::from(rate))
}

/// How long the node was busy, `None` when it did not run this cycle: the
/// server writes zero into `awake` and `finish` for a node not scheduled.
fn busy_nanoseconds(block: &Block) -> Option<i64> {
    (block.awake > 0 && block.finish >= block.awake).then_some(block.finish - block.awake)
}

/// `B/Q`: the share of the period the node spent processing.
fn busy_ratio(block: &Block, period: f64) -> Option<f64> {
    let busy = busy_nanoseconds(block)?;
    (period > 0.0).then(|| busy as f64 / (period * 1e9))
}

fn wait_nanoseconds(block: &Block) -> Option<i64> {
    (block.signal > 0 && block.awake >= block.signal).then_some(block.awake - block.signal)
}

/// What one node did across the whole window.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeHealth {
    /// The node's global id.
    pub id: u32,
    /// The words the registry gave for it, or else the node's own name.
    pub name: String,
    /// It sets the pace; a follower is carried by it.
    pub driver: bool,
    /// A Bluetooth device, by its `device.api`.
    pub bluetooth: bool,
    /// Nanoseconds busy in its worst cycle by share of that cycle's period,
    /// the one block that overran; the next three come from the same cycle.
    pub worst_busy: Option<i64>,
    /// Nanoseconds from the signal to waking, in that cycle.
    pub worst_wait: Option<i64>,
    /// That cycle's period, in milliseconds.
    pub worst_period_ms: Option<f64>,
    /// `worst_busy` over that period.
    pub worst_busy_ratio: Option<f64>,
    /// Interruptions it gained during the window.
    pub xruns: u32,
}

/// Everything one window saw.
#[derive(Clone, Debug)]
pub struct Health {
    /// The rate of the last cycle, in Hz.
    pub rate: Option<u32>,
    /// The quantum of the last cycle, in frames.
    pub quantum: Option<i64>,
    /// The drivers' own interruptions across the window.
    pub xruns: u32,
    /// The busiest any graph got, as a share of the time it had.
    pub load: f32,
    /// How long the window was asked to be.
    pub window: Duration,
    /// Cycles seen.
    pub cycles: usize,
    /// The shortest and longest period of any cycle, in milliseconds: the
    /// graph moves its block size while it runs.
    pub period_ms: Option<(f64, f64)>,
    /// Every node seen, the most interrupted first, then the busiest.
    pub nodes: Vec<NodeHealth>,
}

/// The drivers' interruptions over `cycles`: each driver's count is a
/// running total, so its last minus its first, summed over the drivers.
fn drivers_xruns(cycles: &[Cycle]) -> u32 {
    let mut drivers: HashMap<Option<u32>, (u32, u32)> = HashMap::new();
    for cycle in cycles {
        let driver = cycle.driver.as_ref().map(|block| block.id);
        drivers
            .entry(driver)
            .and_modify(|(_, last)| *last = cycle.xruns)
            .or_insert((cycle.xruns, cycle.xruns));
    }
    drivers
        .values()
        .map(|(first, last)| last.saturating_sub(*first))
        .sum()
}

/// Keep `block` as `node`'s worst cycle when it used more of its `period`
/// (seconds) than the worst so far; by raw time only without a period,
/// since raw times of cycles of different length do not compare.
fn keep_worst(node: &mut NodeHealth, block: &Block, period: Option<f64>) {
    let Some(busy) = busy_nanoseconds(block) else {
        return;
    };
    let ratio = period.and_then(|period| busy_ratio(block, period));
    let worse = match (ratio, node.worst_busy_ratio) {
        (Some(now), Some(worst)) => now > worst,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => node.worst_busy.is_none_or(|worst| busy > worst),
    };
    if worse {
        node.worst_busy = Some(busy);
        node.worst_wait = wait_nanoseconds(block);
        node.worst_period_ms = period.map(|period| period * 1000.0);
        node.worst_busy_ratio = ratio;
    }
}

/// Each node's worst cycle and its interruptions over `cycles`, the most
/// interrupted first, then the busiest.
fn node_health(cycles: &[Cycle], names: &Names) -> Vec<NodeHealth> {
    let mut seen: HashMap<u32, (NodeHealth, u32)> = HashMap::new();
    for cycle in cycles {
        let period = period_seconds(cycle.quantum, cycle.rate);
        let blocks = cycle
            .driver
            .iter()
            .map(|block| (block, true))
            .chain(cycle.followers.iter().map(|block| (block, false)));
        for (block, driver) in blocks {
            let entry = seen.entry(block.id).or_insert_with(|| {
                let name = names
                    .words
                    .get(&block.id)
                    .cloned()
                    .unwrap_or_else(|| block.name.clone());
                let node = NodeHealth {
                    id: block.id,
                    name,
                    driver,
                    bluetooth: names.bluetooth.contains(&block.id),
                    worst_busy: None,
                    worst_wait: None,
                    worst_period_ms: None,
                    worst_busy_ratio: None,
                    xruns: 0,
                };
                (node, block.xruns)
            });
            entry.0.xruns = block.xruns.saturating_sub(entry.1);
            keep_worst(&mut entry.0, block, period);
        }
    }

    let mut nodes: Vec<NodeHealth> = seen.into_values().map(|(node, _)| node).collect();
    nodes.sort_by(|left, right| {
        right
            .xruns
            .cmp(&left.xruns)
            .then(right.worst_busy.cmp(&left.worst_busy))
            .then(left.id.cmp(&right.id))
    });
    nodes
}

/// Fold the cycles into one reading. The counts the server sends are running
/// totals, so the window's figures are differences, never sums.
fn summarize(cycles: &[Cycle], window: Duration, names: &Names) -> Health {
    let last = cycles.last();
    Health {
        rate: last.map(|cycle| cycle.rate).filter(|rate| *rate > 0),
        quantum: last
            .map(|cycle| cycle.quantum)
            .filter(|quantum| *quantum > 0),
        xruns: drivers_xruns(cycles),
        load: cycles.iter().map(|cycle| cycle.load).fold(0.0f32, f32::max),
        window,
        cycles: cycles.len(),
        period_ms: cycles
            .iter()
            .filter_map(|cycle| period_seconds(cycle.quantum, cycle.rate))
            .map(|seconds| seconds * 1000.0)
            .fold(None, |range: Option<(f64, f64)>, period| {
                Some(range.map_or((period, period), |(low, high)| {
                    (low.min(period), high.max(period))
                }))
            }),
        nodes: node_health(cycles, names),
    }
}

/// Which ending the readings support.
#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    /// A follower missed the deadline for a block of sound; `period_ms` and
    /// `took_ms` come from one cycle, `share` is `took_ms` over it.
    Processing {
        /// The node.
        name: String,
        /// The period of its worst cycle, in milliseconds.
        period_ms: f64,
        /// What it took in that cycle, in milliseconds.
        took_ms: f64,
        /// `took_ms` over `period_ms`: `pw-top`'s `B/Q`.
        share: f64,
        /// Blocks it missed in the window.
        xruns: u32,
    },
    /// A Bluetooth device's connection was late.
    Bluetooth {
        /// The device.
        name: String,
        /// Its interruptions in the window.
        xruns: u32,
    },
    /// A device was late delivering blocks.
    Device {
        /// The device.
        name: String,
        /// Its interruptions in the window.
        xruns: u32,
    },
    /// Nothing was caught, and the sound chip may power down after
    /// `seconds` of quiet.
    PowerSave {
        /// The chip's idle time before it powers down.
        seconds: u32,
    },
    /// Interruptions happened and no node can be blamed for them.
    Unattributed {
        /// The drivers' interruptions in the window.
        xruns: u32,
    },
    /// The window was clean.
    Nothing,
}

/// Decide, evidence first: a follower measured over its deadline, then a
/// driver's own interruptions, worded by the device it drives, then the
/// graph's; power saving last, as a suspicion, when nothing was caught.
#[must_use]
pub fn cause_of(health: &Health, power_save: Option<u32>) -> Cause {
    let missed_deadline = health
        .nodes
        .iter()
        .filter(|node| !node.driver && node.xruns > 0)
        .max_by_key(|node| node.xruns);
    if let Some(node) = missed_deadline
        && let (Some(period_ms), Some(busy)) = (node.worst_period_ms, node.worst_busy)
    {
        return Cause::Processing {
            name: node.name.clone(),
            period_ms,
            took_ms: busy as f64 / 1e6,
            share: node.worst_busy_ratio.unwrap_or_default(),
            xruns: node.xruns,
        };
    }
    if let Some(driver) = health
        .nodes
        .iter()
        .find(|node| node.driver && node.xruns > 0)
    {
        let (name, xruns) = (driver.name.clone(), driver.xruns);
        return if driver.bluetooth {
            Cause::Bluetooth { name, xruns }
        } else {
            Cause::Device { name, xruns }
        };
    }
    if health.xruns > 0 {
        return Cause::Unattributed {
            xruns: health.xruns,
        };
    }
    match power_save {
        Some(seconds) if seconds > 0 => Cause::PowerSave { seconds },
        _ => Cause::Nothing,
    }
}

/// How long the Intel HD Audio chip may idle before it powers down, in
/// seconds; zero never. `None` on a machine without the driver.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "kept: a sysfs parameter, which is never a FIFO"
)]
pub fn power_save() -> Option<u32> {
    std::fs::read_to_string("/sys/module/snd_hda_intel/parameters/power_save")
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[cfg(test)]
mod tests;
