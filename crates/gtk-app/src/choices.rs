//! Dropdowns whose choices can be unavailable: a profile a card cannot use
//! now, a socket with nothing plugged in.
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// The list of a dropdown whose choices `available` marks: one that is not
/// shows dimmed and cannot be picked.
pub fn choices_factory(available: &Rc<RefCell<Vec<bool>>>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&gtk::Label::builder().xalign(0.0).build()));
        }
    });
    let available = available.clone();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|text| text.string())
            .unwrap_or_default();
        let choosable = available
            .borrow()
            .get(item.position() as usize)
            .is_none_or(|choosable| *choosable);
        item.set_selectable(choosable);
        item.set_activatable(choosable);
        item.set_accessible_label(&text);
        if let Some(label) = item.child().and_downcast::<gtk::Label>() {
            label.set_text(&text);
            label.set_sensitive(choosable);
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

/// A dropdown over `model` whose unavailable choices cannot be picked.
pub fn dropdown(model: &gtk::StringList, choices: &Rc<RefCell<Vec<bool>>>) -> gtk::DropDown {
    let dropdown = gtk::DropDown::builder()
        .model(model)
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
