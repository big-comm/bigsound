// SPDX-License-Identifier: GPL-3.0-or-later
//! Room on the PipeWire thread for a program's own objects: what it creates
//! on the connection the graph is read on, beside the graph rather than on a
//! second connection that would read the whole graph again.

// allow-noisy-log: diagnostics go through `log`; the program using the crate picks the level.

use std::any::Any;

use pipewire as pw;

use super::{Building, with_metadata};
use crate::graph::{GlobalId, Graph};

/// A program's own work on the PipeWire thread, handed to
/// [`AudioConnection::spawn_extended`](crate::AudioConnection::spawn_extended).
///
/// For objects that have to live on the same connection as the graph and
/// follow it: BigDesktop's screen-share mixes create links whose proxies they
/// hold, rewire them as programs come and go, and give a recorder its
/// microphone back before the desktop quits.
///
/// Every method runs on the PipeWire thread, between two events of its loop,
/// so it must return quickly and never block: the graph, the levels and every
/// command wait while it runs. Objects created on [`Connected::core`] belong
/// to that connection and die with it; the crate says when through
/// [`GraphExtension::disconnected`]. The extension itself is dropped when the
/// thread ends, after the last of these calls.
pub trait GraphExtension {
    /// The server has finished a burst of changes; `connected` carries the
    /// reading as it stands, which is sent to the reader right after this
    /// returns. The place to wire what arrived and let go of what left.
    fn settle(&mut self, connected: &Connected<'_>);

    /// A command sent as [`AudioCommand::Extension`](crate::AudioCommand::Extension),
    /// in the order it was sent among the others. Only while connected: one
    /// sent between servers is logged and dropped, as every command whose
    /// target is gone is.
    fn command(&mut self, connected: &Connected<'_>, command: Box<dyn Any + Send>);

    /// The connection ended: the server went away or the thread is stopping.
    /// Every proxy made on it is dead and is to be dropped; a new connection,
    /// if one comes, starts with an empty graph and its own numbering.
    fn disconnected(&mut self);

    /// The connection is about to be dropped by its owner, while the server
    /// still answers: the last moment to undo what the extension changed on
    /// it. What it writes here reaches the server before the connection
    /// closes: the shutdown waits for a roundtrip, at most a second.
    /// [`GraphExtension::disconnected`] follows. Not called when there is no
    /// connection at that moment.
    fn shutting_down(&mut self, connected: &Connected<'_>);
}

/// The live connection, as a [`GraphExtension`] sees it during one call.
pub struct Connected<'a> {
    building: &'a Building,
    core: &'a pw::core::CoreRc,
    graph: &'a Graph,
}

impl Connected<'_> {
    /// The connection itself, to create objects on: links through
    /// `link-factory`, nodes through `adapter`. What it creates is the
    /// extension's to hold and to drop.
    #[must_use]
    pub fn core(&self) -> &pw::core::CoreRc {
        self.core
    }

    /// The current reading, the same one the reader gets.
    #[must_use]
    pub fn graph(&self) -> &Graph {
        self.graph
    }

    /// Point one stream at a node by its `node.name`, or with `None` hand it
    /// back to the default, as [`AudioCommand::PlayOn`] does.
    ///
    /// By name rather than by id, for a node the extension started itself and
    /// may not have seen in a reading yet. WirePlumber resolves a name only
    /// against nodes facing the stream and does not save it as the stream's
    /// remembered target, which is what a temporary redirection wants.
    ///
    /// Nothing comes back: the next reading shows where the stream went, and
    /// a server with no default metadata leaves only a log line.
    ///
    /// [`AudioCommand::PlayOn`]: crate::AudioCommand::PlayOn
    pub fn set_target(&self, stream: GlobalId, node_name: Option<&str>) {
        match node_name {
            Some(name) => with_metadata(self.building, "default", |metadata| {
                metadata.set_property(stream, "target.object", Some("Spa:String"), Some(name));
            }),
            None => super::command::write_target(self.building, stream, None, &[]),
        }
    }
}

impl Building {
    /// Run `hook` on the extension with the live connection. Whether it ran:
    /// there may be no extension, or no connection.
    pub(super) fn extend(
        &self,
        hook: impl FnOnce(&mut dyn GraphExtension, &Connected<'_>),
    ) -> bool {
        let Some(core) = self.core.borrow().clone() else {
            return false;
        };
        let mut extension = self.extension.borrow_mut();
        let Some(extension) = extension.as_mut() else {
            return false;
        };
        let graph = self.graph.borrow();
        let connected = Connected {
            building: self,
            core: &core,
            graph: &graph,
        };
        hook(extension.as_mut(), &connected);
        true
    }

    /// Hand the extension a command of its own.
    pub(super) fn extension_command(&self, command: Box<dyn Any + Send>) {
        if !self.extend(|extension, connected| extension.command(connected, command)) {
            log::info!("audio: an extension command arrived with no extension or no server");
        }
    }
}
