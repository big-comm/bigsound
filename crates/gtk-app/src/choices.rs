//! Dropdowns whose choices can be unavailable, a profile a card cannot use
//! now or a socket with nothing plugged in, and can carry a dimmed detail
//! under their name, such as a profile's technical name.
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// What a dropdown's list shows of one choice besides its name.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// Whether it can be picked; one that cannot shows dimmed.
    pub available: bool,
    /// The dimmed line under the name; none when empty.
    pub detail: String,
}

/// The name of a list item and the detail under it.
fn choice_lines() -> gtk::Box {
    let lines = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    lines.append(&gtk::Label::builder().xalign(0.0).build());
    lines.append(
        &gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    lines
}

/// The list of a dropdown whose `choices` say which can be picked and what
/// detail each shows.
pub fn choices_factory(choices: &Rc<RefCell<Vec<Choice>>>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&choice_lines()));
        }
    });
    let choices = choices.clone();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|text| text.string())
            .unwrap_or_default();
        let choice = choices.borrow().get(item.position() as usize).cloned();
        let choosable = choice.as_ref().is_none_or(|choice| choice.available);
        let detail = choice.map(|choice| choice.detail).unwrap_or_default();
        item.set_selectable(choosable);
        item.set_activatable(choosable);
        item.set_accessible_label(&text);
        item.set_accessible_description(&detail);
        let Some(lines) = item.child() else {
            return;
        };
        lines.set_sensitive(choosable);
        if let Some(name) = lines.first_child().and_downcast::<gtk::Label>() {
            name.set_text(&text);
        }
        if let Some(under) = lines.last_child().and_downcast::<gtk::Label>() {
            under.set_text(&detail);
            under.set_visible(!detail.is_empty());
        }
    });
    factory
}

/// Put `texts` in `list` unless it already holds them, so an open list is
/// not rebuilt by a reading that changed nothing in it.
pub fn replace_strings(list: &gtk::StringList, texts: &[String]) {
    let same = list.n_items() as usize == texts.len()
        && texts
            .iter()
            .enumerate()
            .all(|(i, text)| list.string(i as u32).as_deref() == Some(text.as_str()));
    if !same {
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        list.splice(0, list.n_items(), &texts);
    }
}

/// What a dropdown's button shows: the choice's name, cut where the button
/// is narrower than it. GTK's own label there never shrinks, which makes the
/// longest name the least width of the page.
fn shown_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let name = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            item.set_child(Some(&name));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|text| text.string())
            .unwrap_or_default();
        if let Some(name) = item.child().and_downcast::<gtk::Label>() {
            name.set_text(&text);
        }
    });
    factory
}

/// A dropdown over `model` whose unavailable choices cannot be picked.
pub fn dropdown(model: &gtk::StringList, choices: &Rc<RefCell<Vec<Choice>>>) -> gtk::DropDown {
    let dropdown = gtk::DropDown::builder()
        .model(model)
        .factory(&shown_factory())
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    dropdown.set_list_factory(Some(&choices_factory(choices)));
    dropdown
}

/// Name a dropdown "Perfil de Áudio interno: Estéreo analógico duplex": what
/// it chooses, then the choice it shows. GTK names its button after the
/// choice alone, by a relation that outranks a label, so that goes first.
pub fn name_dropdown(dropdown: &gtk::DropDown, what: &str) {
    let shown = dropdown
        .selected_item()
        .and_downcast::<gtk::StringObject>()
        .map(|choice| choice.string());
    let name = match shown {
        Some(shown) => format!("{what}: {shown}"),
        None => what.to_owned(),
    };
    for widget in std::iter::once(dropdown.clone().upcast()).chain(dropdown.first_child()) {
        widget.reset_relation(gtk::AccessibleRelation::LabelledBy);
        widget.update_property(&[gtk::accessible::Property::Label(&name)]);
    }
}
