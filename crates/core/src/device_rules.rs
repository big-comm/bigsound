//! The WirePlumber rules BigSound writes for one sound card's output at the
//! person's request, each in a file of its own under
//! `$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d`: removing the file
//! undoes it. WirePlumber reads them when it starts, so a rule written or
//! removed takes effect once it restarts.
//!
//! A file is BigSound's while it holds exactly the rule written: one
//! changed by hand is reported and left alone.

use crate::state_files::{atomic_write, read_regular_file, remove_stale_temporaries};
use big_os_kit::settings::config_home;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

/// The frames of margin a device given more buffering keeps ahead of the
/// sound card.
const HEADROOM: u32 = 1024;

/// The largest rule file read: a rule BigSound writes is a few hundred
/// bytes.
const RULE_LIMIT: usize = 4096;

/// The longest node name a rule is written for.
const NODE_LIMIT: usize = 240;

/// What a rule changes on its device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adjustment {
    /// A larger margin ahead of the card (`api.alsa.headroom`): fewer
    /// interruptions, a little more delay.
    Headroom,
    /// The device never suspends when quiet
    /// (`session.suspend-timeout-seconds = 0`): no pause when sound starts,
    /// more power.
    KeepAwake,
}

impl Adjustment {
    /// The start of its file's name, before the node's name.
    fn prefix(self) -> &'static str {
        match self {
            Adjustment::Headroom => "51-bigsound-headroom-",
            Adjustment::KeepAwake => "52-bigsound-awake-",
        }
    }
}

/// Whether a rule can be written for the node named `node`: a sound card's
/// node (WirePlumber's ALSA monitor applies `monitor.alsa.rules` to those
/// only) whose name is quoted in the rule and used in the file's name as
/// it is.
#[must_use]
pub fn offered(node: &str) -> bool {
    node.starts_with("alsa_")
        && node.len() <= NODE_LIMIT
        && node
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// The directory WirePlumber reads the person's configuration fragments
/// from.
fn directory() -> PathBuf {
    config_home().join("wireplumber/wireplumber.conf.d")
}

fn rule(node: &str, adjustment: Adjustment) -> String {
    let property = match adjustment {
        Adjustment::Headroom => format!("api.alsa.headroom = {HEADROOM}"),
        Adjustment::KeepAwake => String::from("session.suspend-timeout-seconds = 0"),
    };
    format!(
        "# Written by BigSound at your request. Remove this file to undo it.\n\
         monitor.alsa.rules = [\n  {{\n    matches = [ {{ node.name = \"{node}\" }} ]\n    \
         actions = {{ update-props = {{ {property} }} }}\n  }}\n]\n"
    )
}

fn path_in(directory: &Path, node: &str, adjustment: Adjustment) -> Result<PathBuf, Error> {
    if !offered(node) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("no rule is written for the node {node:?}"),
        ));
    }
    Ok(directory.join(format!("{}{node}.conf", adjustment.prefix())))
}

fn in_force_in(directory: &Path, node: &str, adjustment: Adjustment) -> Result<bool, Error> {
    let path = path_in(directory, node, adjustment)?;
    match read_regular_file(&path, RULE_LIMIT) {
        Ok(bytes) if bytes == rule(node, adjustment).as_bytes() => Ok(true),
        Ok(_) => Err(Error::other(format!(
            "{} was changed outside BigSound",
            path.display()
        ))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether BigSound's rule `adjustment` for `node` is written.
///
/// # Errors
///
/// When `node` is not [`offered`], when its file holds something else than
/// the rule, and when it cannot be read.
pub fn in_force(node: &str, adjustment: Adjustment) -> Result<bool, Error> {
    in_force_in(&directory(), node, adjustment)
}

fn set_in(directory: &Path, node: &str, adjustment: Adjustment, wanted: bool) -> Result<(), Error> {
    if in_force_in(directory, node, adjustment)? == wanted {
        return Ok(());
    }
    let path = path_in(directory, node, adjustment)?;
    remove_stale_temporaries(directory);
    if wanted {
        atomic_write(&path, rule(node, adjustment).as_bytes(), false)
    } else {
        std::fs::remove_file(&path)
    }
}

/// Write BigSound's rule `adjustment` for `node` (`wanted`), or remove it.
/// Nothing changes when it already is as wanted.
///
/// # Errors
///
/// Those of [`in_force`], and when writing or removing the file fails.
pub fn set(node: &str, adjustment: Adjustment, wanted: bool) -> Result<(), Error> {
    set_in(&directory(), node, adjustment, wanted)
}

fn every_in_force_in(directory: &Path) -> Result<Vec<(String, Adjustment)>, Error> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        for adjustment in [Adjustment::Headroom, Adjustment::KeepAwake] {
            let node = name
                .strip_prefix(adjustment.prefix())
                .and_then(|rest| rest.strip_suffix(".conf"));
            let Some(node) = node.filter(|node| offered(node)) else {
                continue;
            };
            if in_force_in(directory, node, adjustment).unwrap_or(false) {
                found.push((node.to_owned(), adjustment));
            }
        }
    }
    found.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then(left.1.prefix().cmp(right.1.prefix()))
    });
    Ok(found)
}

/// Every rule of BigSound's in force, by node name, in order. A file
/// changed by hand is not BigSound's and is left out.
///
/// # Errors
///
/// When the directory cannot be read.
pub fn every_in_force() -> Result<Vec<(String, Adjustment)>, Error> {
    every_in_force_in(&directory())
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "tests read only files they made, the repository holds or /proc shows"
    )]
    use super::*;

    const NODE: &str = "alsa_output.pci-0000_00_1f.3.analog-stereo";

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("bigsound-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        directory
    }

    /// The rule WirePlumber reads: the node by its name and the one
    /// property. Oracle: `monitor.alsa.rules` in WirePlumber 0.5's
    /// documentation, and the properties `api.alsa.headroom` and
    /// `session.suspend-timeout-seconds` of its ALSA nodes.
    #[test]
    fn rules_name_their_property() {
        let headroom = rule(NODE, Adjustment::Headroom);
        assert!(
            headroom.contains(&format!("node.name = \"{NODE}\"")),
            "{headroom}"
        );
        assert!(headroom.contains("update-props = { api.alsa.headroom = 1024 }"));
        let awake = rule(NODE, Adjustment::KeepAwake);
        assert!(awake.contains("update-props = { session.suspend-timeout-seconds = 0 }"));
        assert!(!awake.contains("headroom") && !headroom.contains("suspend"));
    }

    /// Each rule in a file of its own, written, found and removed apart
    /// from the other.
    #[test]
    fn rules_set_apart() {
        let directory = scratch("apart");
        assert!(!in_force_in(&directory, NODE, Adjustment::Headroom).unwrap());
        set_in(&directory, NODE, Adjustment::Headroom, true).unwrap();
        set_in(&directory, NODE, Adjustment::KeepAwake, true).unwrap();
        assert_eq!(
            every_in_force_in(&directory).unwrap(),
            [
                (NODE.to_owned(), Adjustment::Headroom),
                (NODE.to_owned(), Adjustment::KeepAwake)
            ]
        );
        set_in(&directory, NODE, Adjustment::Headroom, false).unwrap();
        set_in(&directory, NODE, Adjustment::Headroom, false).unwrap();
        assert!(!in_force_in(&directory, NODE, Adjustment::Headroom).unwrap());
        assert!(in_force_in(&directory, NODE, Adjustment::KeepAwake).unwrap());
        let names: Vec<_> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [format!("52-bigsound-awake-{NODE}.conf")]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A rule changed by hand is the person's: neither overwritten, removed
    /// nor listed as BigSound's.
    #[test]
    fn edited_rule_left_alone() {
        let directory = scratch("edited");
        set_in(&directory, NODE, Adjustment::Headroom, true).unwrap();
        let path = path_in(&directory, NODE, Adjustment::Headroom).unwrap();
        std::fs::write(&path, "monitor.alsa.rules = []\n").unwrap();
        assert!(in_force_in(&directory, NODE, Adjustment::Headroom).is_err());
        assert!(set_in(&directory, NODE, Adjustment::Headroom, false).is_err());
        assert!(set_in(&directory, NODE, Adjustment::Headroom, true).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "monitor.alsa.rules = []\n"
        );
        assert!(every_in_force_in(&directory).unwrap().is_empty());
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Only a sound card's node with a plain name: a quote, a path or a
    /// Bluetooth device never reaches the rule or the file's name, and
    /// writing a rule for one leaves no file in the folder or beside it.
    #[test]
    fn node_names_refused() {
        let root = scratch("refused");
        let directory = root.join("wireplumber.conf.d");
        std::fs::create_dir_all(&directory).unwrap();
        for node in [
            "alsa_output.\"injected",
            "alsa_output/../../x",
            "bluez_output.00_11.1",
            "",
            &format!("alsa_{}", "x".repeat(NODE_LIMIT)),
        ] {
            assert!(!offered(node), "{node}");
            assert!(
                set_in(&directory, node, Adjustment::KeepAwake, true).is_err(),
                "{node}"
            );
        }
        assert!(offered(NODE));
        let entries = |path: &Path| -> Vec<std::ffi::OsString> {
            std::fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect()
        };
        assert_eq!(entries(&root), ["wireplumber.conf.d"]);
        assert!(entries(&directory).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
