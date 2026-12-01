//! Programs installed on the system, found by the id of their desktop
//! entry: whether one is there, the program itself, and starting it.
use gtk::prelude::*;
use gtk::{gio, glib};

/// Whether the desktop entry `id` is in an XDG data directory, without
/// parsing every installed one.
pub fn installed(id: &str) -> bool {
    std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .any(|dir| dir.join("applications").join(id).is_file())
}

/// The program of the desktop entry `id`. Reads every desktop file: for a
/// click, or off the main loop.
pub fn app(id: &str) -> Option<gio::AppInfo> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the owner of the lookup by desktop id"
    )]
    let apps = gio::AppInfo::all();
    apps.into_iter()
        .find(|app| app.id().is_some_and(|each| each == id))
}

/// Start the program of the desktop entry `id` from `widget`, so the
/// compositor gives it the focus; a failure is said under `failure`.
pub fn launch(widget: &impl IsA<gtk::Widget>, id: &str, failure: &str) {
    let Some(app) = app(id) else {
        crate::show_error(widget, failure, id);
        return;
    };
    let context = WidgetExt::display(widget).app_launch_context();
    if let Err(error) = app.launch(&[], Some(&context)) {
        crate::show_error(widget, failure, error.message());
    }
}
