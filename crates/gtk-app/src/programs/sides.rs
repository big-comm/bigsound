//! "Volume de cada lado" of a card in Programas: its toggle and, while it
//! is on, one volume per channel. The card's own volume keeps the balance
//! they set.
use crate::controls::{Slider, Spec, Unit};
use crate::home::text;
use crate::mixer;
use crate::tr;
use bigsound_audio::Volume;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(super) struct Sides {
    /// The toggle and the lines; hidden for one channel, which has no side.
    pub(super) root: gtk::Box,
    /// "Volume de cada lado", which its owner may place elsewhere.
    pub(super) toggle: gtk::ToggleButton,
    lines: gtk::Grid,
    sliders: RefCell<Vec<Rc<Slider>>>,
    /// The channel positions and whose volumes the lines were built for.
    built: RefCell<(Vec<u32>, String)>,
    /// The linear levels shown, which a line changes one of.
    levels: Rc<RefCell<Vec<f32>>>,
    updating: Rc<Cell<bool>>,
    write: Rc<dyn Fn(Vec<f32>)>,
}

impl Sides {
    /// The volumes of each side, which `write` writes as linear levels, one
    /// per channel.
    pub(super) fn new(write: impl Fn(Vec<f32>) + 'static) -> Rc<Self> {
        // A child label, so the accessible name can say whose sides they are.
        let toggle = gtk::ToggleButton::builder()
            .child(&gtk::Label::new(None))
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .build();
        let lines = gtk::Grid::builder()
            .column_spacing(10)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        toggle
            .bind_property("active", &lines, "visible")
            .sync_create()
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .visible(false)
            .build();
        root.append(&toggle);
        root.append(&lines);
        Rc::new(Sides {
            root,
            toggle,
            lines,
            sliders: RefCell::default(),
            built: RefCell::default(),
            levels: Rc::default(),
            updating: Rc::default(),
            write: Rc::new(write),
        })
    }

    /// Show the channels of `volume`, the volume of `name`.
    pub(super) fn show(&self, volume: Option<&Volume>, name: &str) {
        let channels = volume.map_or(&[][..], |volume| &volume.channels);
        self.root.set_visible(channels.len() > 1);
        self.toggle.set_visible(channels.len() > 1);
        let positions = match volume {
            Some(volume) if volume.positions.len() == channels.len() => volume.positions.clone(),
            _ => vec![0; channels.len()],
        };
        let built = (positions, name.to_owned());
        if *self.built.borrow() != built {
            self.build(&built.0, name);
            self.built.replace(built);
        }
        self.levels.replace(channels.to_vec());
        self.updating.set(true);
        for (slider, level) in self.sliders.borrow().iter().zip(channels) {
            let percent = Volume::percent_of_level(*level);
            if !mixer::held(&slider.scale) && (slider.scale.value() - percent).abs() >= 0.5 {
                slider.scale.set_value(percent.round());
            }
        }
        self.updating.set(false);
    }

    /// One line per channel at `positions`, named after `name`.
    fn build(&self, positions: &[u32], name: &str) {
        while let Some(child) = self.lines.first_child() {
            self.lines.remove(&child);
        }
        let named = mixer::per_channel(positions.len(), false);
        if let Some(label) = self.toggle.child().and_downcast::<gtk::Label>() {
            label.set_text(&named.title);
        }
        self.toggle
            .update_property(&[gtk::accessible::Property::Label(
                &named.of.replace("{name}", name),
            )]);
        self.lines
            .update_property(&[gtk::accessible::Property::Label(
                &tr("Channels of {name}").replace("{name}", name),
            )]);
        let stereo = mixer::stereo(positions);
        let mut sliders = Vec::new();
        for (index, position) in positions.iter().enumerate() {
            let channel = mixer::channel_name(*position, stereo, index);
            let slider = self.slider(index, &channel, name);
            let label = text(&["caption"]);
            label.set_text(&channel);
            let row = i32::try_from(index * 2).unwrap_or(i32::MAX - 1);
            self.lines.attach(&label, 0, row, 1, 1);
            self.lines.attach(&slider.scale, 1, row, 1, 1);
            self.lines.attach(&slider.value, 2, row, 1, 1);
            self.lines.attach(&slider.hint, 1, row + 1, 2, 1);
            sliders.push(slider);
        }
        self.sliders.replace(sliders);
    }

    /// The volume of the channel at `index`, called `channel`, of `name`.
    fn slider(&self, index: usize, channel: &str, name: &str) -> Rc<Slider> {
        let mut spec = Spec::new("", "", "", 0.0, mixer::MAX, 1.0, 1.0, Unit::Percent);
        spec.title = tr("{channel}: {name}")
            .replace("{channel}", channel)
            .replace("{name}", name);
        let (levels, updating, write) = (
            self.levels.clone(),
            self.updating.clone(),
            self.write.clone(),
        );
        let slider = Slider::new(spec, gtk::Orientation::Horizontal, false, move |slider| {
            if updating.get() {
                return;
            }
            let mut channels = levels.borrow().clone();
            if let Some(level) = channels.get_mut(index) {
                *level = Volume::level_of_percent(slider.scale.value());
                write(channels);
            }
        });
        slider.scale.set_hexpand(true);
        slider.scale.add_css_class("volume");
        slider
    }
}
