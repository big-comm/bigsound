//! Where a program plays or records from: where it does now, the choices
//! of where else, the button and menu that offer them, and the write that
//! sends the program there.
use crate::audio::Audio;
use crate::naming::{icon, naming, Naming};
use crate::running;
use crate::tr;
use bigsound_audio::{AudioCommand, GlobalId, Graph, Node, NodeKind};
use bigsound_core::state::State;
use bigsound_core::voice::FILTER_SINK;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// One choice of a route menu: its label, its icons, and the node name it
/// sends the program to; the empty name follows the device in use.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    label: String,
    icons: &'static [&'static str],
    node: String,
}

/// One section of a route menu: its heading and its choices.
pub(super) type Section = (Option<String>, Vec<Choice>);

/// How a device reads on a program's card: a sink a recording reads is
/// what that output plays.
pub(super) fn device_naming(graph: &Graph, device: &Node, recording: bool) -> Naming {
    let mut naming = naming(graph, device);
    if recording && device.kind == NodeKind::Sink {
        naming.name = tr("What plays on {device}").replace("{device}", &naming.name);
        naming.short = tr("What plays on {device}").replace("{device}", &naming.short);
    }
    naming
}

/// The choices of a route menu for `nodes`, each named by the label `what`
/// gives it, with `{device}`, or by its name alone. Two devices of one kind
/// read apart by their product.
fn device_choices(
    graph: &Graph,
    nodes: &[&Node],
    what: impl Fn(&Node) -> Option<String>,
) -> Vec<Choice> {
    let namings: Vec<_> = nodes.iter().map(|node| naming(graph, node)).collect();
    nodes
        .iter()
        .zip(&namings)
        .map(|(node, naming)| {
            let twin = namings
                .iter()
                .filter(|other| other.name == naming.name)
                .count()
                > 1;
            let name = if twin && !naming.detail.is_empty() {
                format!("{} · {}", naming.name, naming.detail)
            } else {
                naming.name.clone()
            };
            Choice {
                label: what(node)
                    .map_or_else(|| name.clone(), |what| what.replace("{device}", &name)),
                icons: naming.icons,
                node: node.name.clone(),
            }
        })
        .collect()
}

/// The choices of the route menu of a playing or a recording program, with
/// BigSound's `state`.
pub(super) fn route_sections(graph: &Graph, state: &State, recording: bool) -> Vec<Section> {
    let in_use = if recording {
        graph.default_source()
    } else {
        graph.default_sink()
    };
    let follow = in_use.map(|in_use| Choice {
        label: tr("Always the device in use (now {device})")
            .replace("{device}", &device_naming(graph, in_use, recording).name),
        icons: &[],
        node: String::new(),
    });
    let mut sections: Vec<Section> = vec![(None, follow.into_iter().collect())];
    if recording {
        let inputs = crate::devices::devices(graph, NodeKind::Source);
        sections.push((
            Some(tr("Microphones")),
            device_choices(graph, &inputs, |_| None),
        ));
        let outputs: Vec<&Node> = crate::devices::devices(graph, NodeKind::Sink)
            .into_iter()
            .filter(|sink| graph.has_monitor(sink.id))
            .collect();
        let what = |output: &Node| {
            Some(if running::recorded_unprocessed(state, &output.name) {
                tr("What plays on {device} (without BigSound's adjustments)")
            } else {
                tr("What plays on {device}")
            })
        };
        sections.push((
            Some(tr("What plays")),
            device_choices(graph, &outputs, what),
        ));
    } else {
        let outputs = crate::devices::devices(graph, NodeKind::Sink);
        sections.push((None, device_choices(graph, &outputs, |_| None)));
    }
    sections
}

/// Where a stream's sound goes, or comes from.
pub(super) struct Place {
    pub(super) device: GlobalId,
    pub(super) naming: Naming,
    /// Chosen for the program, and not the device in use.
    pub(super) away: bool,
}

/// Whether the playing stream `node` goes through the voice filter, which
/// plays on the device in use wherever the stream was sent.
pub(super) fn filtered(graph: &Graph, node: &Node) -> bool {
    graph.links_out_of(node.id).any(|link| {
        graph
            .node(link.input_node)
            .is_some_and(|sink| sink.name == FILTER_SINK)
    })
}

/// Where the stream `node` plays, or records from when `recording`, and the
/// `node.name` of the device chosen for it, empty while it follows the
/// device in use. A `filtered` stream plays on the device in use.
pub(super) fn place(
    graph: &Graph,
    node: &Node,
    recording: bool,
    filtered: bool,
) -> (Option<Place>, String) {
    let in_use = if recording {
        graph.default_source()
    } else {
        graph.default_sink()
    };
    let pinned = graph.pinned_to(node.id).and_then(|id| graph.node(id));
    let place = match (pinned.filter(|_| !filtered), in_use) {
        (Some(device), in_use) => Some(Place {
            device: device.id,
            naming: device_naming(graph, device, recording),
            away: in_use.is_none_or(|in_use| in_use.id != device.id),
        }),
        (None, Some(in_use)) => Some(Place {
            device: in_use.id,
            naming: device_naming(graph, in_use, recording),
            away: false,
        }),
        (None, None) => None,
    };
    let chosen = pinned.map(|device| device.name.clone()).unwrap_or_default();
    (place, chosen)
}

/// Send `stream` to the device named `node`, or back to the device in use
/// for the empty name.
pub(super) fn send(audio: &Weak<Audio>, stream: GlobalId, node: &str, recording: bool) {
    let Some(audio) = audio.upgrade() else {
        return;
    };
    let device = if node.is_empty() {
        None
    } else {
        let graph = audio.graph();
        let found = graph.as_ref().and_then(|graph| {
            graph
                .nodes()
                .find(|each| each.kind.is_device() && each.name == node)
                .map(|each| each.id)
        });
        match found {
            Some(id) => Some(id),
            None => return,
        }
    };
    audio.send(if recording {
        AudioCommand::RecordFrom { stream, device }
    } else {
        AudioCommand::PlayOn { stream, device }
    });
}

/// A button that opens the menu of where a program can play or record
/// from, the choice in force ticked.
pub(super) struct RouteMenu {
    pub(super) button: gtk::MenuButton,
    popover: gtk::Popover,
    items: gtk::Box,
    /// Each item with the node it chooses and its tick.
    choices: RefCell<Vec<(String, gtk::Button, gtk::Image)>>,
    sections: RefCell<Vec<Section>>,
    choose: Box<dyn Fn(&str)>,
}

impl RouteMenu {
    /// The menu `button` opens; `choose` takes the `node.name` chosen, empty
    /// for the device in use.
    pub(super) fn new(button: gtk::MenuButton, choose: impl Fn(&str) + 'static) -> Rc<Self> {
        let items = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        let popover = gtk::Popover::builder()
            .child(&items)
            .has_arrow(false)
            .css_classes(["menu"])
            .build();
        button.set_popover(Some(&popover));
        Rc::new(RouteMenu {
            button,
            popover,
            items,
            choices: RefCell::default(),
            sections: RefCell::default(),
            choose: Box::new(choose),
        })
    }

    /// Whether the button opens the menu. The toggle inside it too, which is
    /// what a screen reader reads: GTK tells it nothing of its parent's state.
    pub(super) fn set_usable(&self, usable: bool) {
        self.button.set_sensitive(usable);
        if let Some(toggle) = self.button.first_child() {
            toggle.set_sensitive(usable);
        }
    }

    /// Show `sections`, rebuilt only when they change, with the choice of
    /// the node named `chosen` ticked.
    pub(super) fn show(self: &Rc<Self>, sections: &[Section], chosen: &str) {
        if *self.sections.borrow() != sections {
            self.list(sections);
            self.sections.replace(sections.to_vec());
        }
        for (node, button, tick) in self.choices.borrow().iter() {
            let on = node == chosen;
            tick.set_opacity(if on { 1.0 } else { 0.0 });
            button.update_state(&[gtk::accessible::State::Checked(if on {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
        }
    }

    fn list(self: &Rc<Self>, sections: &[Section]) {
        while let Some(child) = self.items.first_child() {
            self.items.remove(&child);
        }
        let mut choices = Vec::new();
        for (heading, section) in sections.iter().filter(|(_, section)| !section.is_empty()) {
            if !choices.is_empty() {
                self.items
                    .append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            if let Some(heading) = heading {
                self.items.append(
                    &gtk::Label::builder()
                        .label(heading)
                        .xalign(0.0)
                        .css_classes(["menu-heading", "caption-heading", "dim-label"])
                        .build(),
                );
            }
            for choice in section {
                let (button, tick) = self.choice(choice);
                self.items.append(&button);
                choices.push((choice.node.clone(), button, tick));
            }
        }
        self.choices.replace(choices);
    }

    /// One item of the menu, a radio item to a screen reader: GTK 4.24
    /// gives the items of a menu model no accessible name.
    fn choice(self: &Rc<Self>, choice: &Choice) -> (gtk::Button, gtk::Image) {
        let content = gtk::Box::builder().spacing(8).build();
        let image = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        if !choice.icons.is_empty() {
            image.set_from_gicon(&icon(choice.icons));
        }
        content.append(&image);
        content.append(
            &gtk::Label::builder()
                .label(&choice.label)
                .xalign(0.0)
                .hexpand(true)
                .build(),
        );
        let tick = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        content.append(&tick);
        let button = gtk::Button::builder()
            .accessible_role(gtk::AccessibleRole::MenuItemRadio)
            .child(&content)
            .css_classes(["flat", "menu-item"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&choice.label)]);
        let (weak, node) = (Rc::downgrade(self), choice.node.clone());
        button.connect_clicked(move |_| {
            if let Some(menu) = weak.upgrade() {
                menu.popover.popdown();
                (menu.choose)(&node);
            }
        });
        (button, tick)
    }
}
