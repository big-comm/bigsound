//! Where a gettext domain's catalog is read from, for the window and the
//! desktop notification of failed plugins alike.

use std::path::PathBuf;

/// The directory to bind `domain` to: the user's data directory, where
/// `scripts/install.sh` puts a catalog, when it holds one for a language of
/// the session's locale, else `/usr/share/locale`, where the package
/// installs them. Call it after `setlocale`, which sets those languages.
#[must_use]
pub fn catalog_dir(domain: &str) -> PathBuf {
    let user_dir = glib::user_data_dir().join("locale");
    let catalog = format!("{domain}.mo");
    let has_catalog = glib::language_names().iter().any(|language| {
        language != "C"
            && user_dir
                .join(language.as_str())
                .join("LC_MESSAGES")
                .join(&catalog)
                .is_file()
    });
    if has_catalog {
        user_dir
    } else {
        PathBuf::from("/usr/share/locale")
    }
}
