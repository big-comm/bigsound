//! Otimizado para: Automático shows what it applies; Escolher, a tile per
//! target, Som original among them, and the tiles of the saved presets.
use crate::targets::TARGETS;
use crate::{icon_tile, tr};
use gtk::gio;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

/// One tile and the profile it applies.
pub(super) struct Tile {
    pub(super) profile: String,
    pub(super) child: gtk::FlowBoxChild,
    /// "Automatic choice", on the tile Automático picks.
    pub(super) caption: gtk::Label,
    /// What the tile does, which for Som original depends on the device.
    pub(super) subtitle: gtk::Label,
}

impl Tile {
    /// Say what the tile does: `subtitle`, under its title and to a screen
    /// reader.
    pub(super) fn describe(&self, subtitle: &str) {
        if self.subtitle.text() != subtitle {
            self.subtitle.set_text(subtitle);
            self.child
                .update_property(&[gtk::accessible::Property::Description(subtitle)]);
        }
    }
}

/// The title and the subtitle of a tile, and its subtitle and its
/// "Automatic choice" caption, hidden.
fn tile_titles(title: &str, subtitle: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let titles = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(1)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    titles.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build(),
    );
    let described = gtk::Label::builder()
        .label(subtitle)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
        .build();
    titles.append(&described);
    let caption = gtk::Label::builder()
        .label(tr("Automatic choice"))
        .xalign(0.0)
        .css_classes(["caption-heading"])
        .visible(false)
        .build();
    titles.append(&caption);
    (titles, described, caption)
}

/// A tile with `icon`, `title` and `subtitle`, a check mark while chosen,
/// and room for `extra` at its end; the profile it applies is `profile`.
pub(super) fn tile(
    profile: &str,
    icon: &impl IsA<gio::Icon>,
    title: &str,
    subtitle: &str,
    extra: Option<&gtk::Widget>,
) -> Tile {
    let image = gtk::Image::builder()
        .gicon(icon)
        .pixel_size(20)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile", "small"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let (titles, described, caption) = tile_titles(title, subtitle);
    let mark = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .pixel_size(12)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(6)
        .margin_end(6)
        .css_classes(["tile-mark"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let body = gtk::Box::builder()
        .spacing(12)
        .css_classes(["tile"])
        .build();
    body.append(&image);
    body.append(&titles);
    // The mark and the menu float over the corners, so the text keeps the width.
    let layers = gtk::Overlay::builder().child(&body).build();
    layers.add_overlay(&mark);
    if let Some(extra) = extra {
        extra.set_halign(gtk::Align::End);
        extra.set_valign(gtk::Align::End);
        extra.set_margin_end(4);
        extra.set_margin_bottom(4);
        body.add_css_class("with-menu");
        layers.add_overlay(extra);
    }
    let child = gtk::FlowBoxChild::builder().child(&layers).build();
    child.update_property(&[
        gtk::accessible::Property::Label(title),
        gtk::accessible::Property::Description(subtitle),
    ]);
    Tile {
        profile: profile.to_string(),
        child,
        caption,
        subtitle: described,
    }
}

pub(super) fn tile_box() -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .min_children_per_line(2)
        .max_children_per_line(2)
        .homogeneous(true)
        .column_spacing(8)
        .row_spacing(8)
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["tiles"])
        .build()
}

/// The group of Otimizado para and its parts.
pub(super) struct Targets {
    pub(super) group: adw::PreferencesGroup,
    /// Automático or Escolher.
    pub(super) mode: adw::ToggleGroup,
    /// Automático's row, or Escolher's tiles.
    pub(super) stack: gtk::Stack,
    pub(super) auto_row: adw::ActionRow,
    pub(super) auto_icon: gtk::Image,
    /// The tiles of the targets, and the list that holds them.
    pub(super) tiles: Vec<Tile>,
    pub(super) list: gtk::FlowBox,
    pub(super) presets_head: gtk::Label,
    pub(super) presets_box: gtk::FlowBox,
}

/// Automático or Escolher, remembered for each device.
fn mode_toggles() -> adw::ToggleGroup {
    let mode = adw::ToggleGroup::builder()
        .css_classes(["small"])
        .valign(gtk::Align::Center)
        .build();
    mode.add(
        adw::Toggle::builder()
            .name("auto")
            .label(tr("Automatic"))
            .build(),
    );
    mode.add(
        adw::Toggle::builder()
            .name("escolher")
            .label(tr("Choose"))
            .build(),
    );
    mode.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(&tr(
            "How to choose the optimization",
        ))]);
    mode.set_tooltip_text(Some(&tr("Remembered for each device")));
    mode
}

/// A tile per target, in the order they show.
fn target_tiles() -> (gtk::FlowBox, Vec<Tile>) {
    let list = tile_box();
    list.update_property(&[gtk::accessible::Property::Label(&tr("Optimized for"))]);
    let mut tiles = Vec::new();
    for target in &TARGETS {
        let tile = tile(
            target.profile,
            &target.icon(),
            &target.title(),
            &target.subtitle(false),
            None,
        );
        list.append(&tile.child);
        tiles.push(tile);
    }
    (list, tiles)
}

impl Targets {
    pub(super) fn new() -> Self {
        let auto_icon = icon_tile(&gio::ThemedIcon::new("audio-speakers-symbolic"));
        let auto_row = adw::ActionRow::builder()
            .subtitle(tr("Automatic choice"))
            .activatable(false)
            .focusable(false)
            .build();
        auto_row.add_prefix(&auto_icon);
        let (list, tiles) = target_tiles();
        let presets_box = tile_box();
        presets_box.update_property(&[gtk::accessible::Property::Label(&tr("My profiles"))]);
        presets_box.set_visible(false);
        let targets = Targets {
            group: adw::PreferencesGroup::builder()
                .title(tr("Optimized for"))
                .build(),
            mode: mode_toggles(),
            stack: gtk::Stack::builder()
                .vhomogeneous(false)
                .hhomogeneous(false)
                .build(),
            auto_row,
            auto_icon,
            tiles,
            list,
            presets_head: gtk::Label::builder()
                .label(tr("My profiles"))
                .xalign(0.0)
                .css_classes(["heading", "presets-head"])
                .visible(false)
                .build(),
            presets_box,
        };
        targets.assemble();
        targets
    }

    /// Automático's row and Escolher's tiles in the stack, under the mode.
    fn assemble(&self) {
        let auto_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        auto_list.append(&self.auto_row);
        let choose = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        choose.append(&self.list);
        choose.append(&self.presets_head);
        choose.append(&self.presets_box);
        self.stack.add_named(&auto_list, Some("auto"));
        self.stack.add_named(&choose, Some("escolher"));
        self.group.set_header_suffix(Some(&self.mode));
        self.group.add(&self.stack);
    }
}
