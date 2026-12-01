//! The formats of a device's ⌄ on HDMI or S/PDIF: a check per format the
//! receiver decodes, which pass to it without conversion; PCM always does.
use crate::tr;
use bigsound_audio::Iec958Codec;
use gtk::prelude::*;
use libadwaita as adw;

const FORMATS: [(Iec958Codec, &str); 8] = [
    (Iec958Codec::Pcm, "PCM"),
    (Iec958Codec::Ac3, "AC-3"),
    (Iec958Codec::Eac3, "E-AC-3"),
    (Iec958Codec::Dts, "DTS"),
    (Iec958Codec::DtsHd, "DTS-HD"),
    (Iec958Codec::TrueHd, "TrueHD"),
    (Iec958Codec::Mpeg, "MPEG"),
    (Iec958Codec::Aac, "AAC"),
];

/// What the formats are, over their checks.
fn formats_titles() -> gtk::Box {
    let titles = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .build();
    titles.append(
        &gtk::Label::builder()
            .label(tr("Formats the receiver decodes"))
            .xalign(0.0)
            .build(),
    );
    titles.append(
        &gtk::Label::builder()
            .label(tr("They pass straight to the receiver, without conversion"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    titles
}

/// The formats of ⌄ on HDMI: the row, a check per format, PCM always on,
/// and the group of checks.
pub(super) fn formats_row() -> (
    gtk::ListBoxRow,
    Vec<(Iec958Codec, gtk::CheckButton)>,
    gtk::Box,
) {
    let group = gtk::Box::builder()
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    let checks = adw::WrapBox::builder()
        .child_spacing(18)
        .line_spacing(6)
        .build();
    let mut formats = Vec::new();
    for (codec, label) in FORMATS {
        let check = gtk::CheckButton::with_label(label);
        if codec == Iec958Codec::Pcm {
            check.set_active(true);
            check.set_sensitive(false);
            check.set_tooltip_text(Some(&tr("Regular sound (PCM) always passes")));
        }
        checks.append(&check);
        formats.push((codec, check));
    }
    group.append(&checks);
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["formats"])
        .build();
    column.append(&formats_titles());
    column.append(&group);
    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .focusable(false)
        .child(&column)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(&tr(
        "Formats the receiver decodes",
    ))]);
    (row, formats, group)
}
