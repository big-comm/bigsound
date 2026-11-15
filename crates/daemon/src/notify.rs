//! The desktop notification that a module failed and the sound plays
//! without part of the processing: one per module that newly fails while
//! processing is on, never again while its fault stands, sent through
//! `org.freedesktop.Notifications` on the session bus. It is skipped while
//! the window is open, which shows the failure itself: the window is a
//! `GApplication` and owns its application id on the bus while it runs. The
//! notification goes once no module fails; its default action opens the
//! window.
//!
//! The text comes from the window's catalog (`bigsound.mo`, domain
//! `bigsound`), by msgids the window already uses, so the daemon ships no
//! strings of its own to translate.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use crate::command;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use zbus::zvariant::Variant;

/// The window's application id: its desktop entry, its icon and the name it
/// owns on the session bus while it runs.
const APP_ID: &str = "com.bigcommunity.BigSound";
const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";
/// The window's gettext domain, whose catalog holds the two texts below.
const TEXT_DOMAIN: &str = "bigsound";
/// The notification's summary: the window's page that shows the failure.
const SUMMARY: &str = "Audio processing";
/// Its body: the window's own sentence for a failure it cannot pin on one
/// module and one device. A fault file names neither the device nor, once
/// several modules fail, one module the sentence could start with.
const BODY: &str = "A module failed on a device: its sound plays without part of the processing.";

/// Read the catalog of the locale the session runs in: the one in the
/// user's data directory (where `scripts/install.sh` puts it) when it holds
/// a language of the locale, else the system's, as the window does. Only
/// messages take the locale; numbers and the tools the daemon runs stay in C.
///
/// # Safety
/// No other thread may run yet: `setlocale` changes the process's locale
/// without synchronization and reads the environment.
pub unsafe fn init_i18n() {
    // SAFETY: the caller runs this before any other thread starts.
    unsafe { gettextrs::setlocale(gettextrs::LocaleCategory::LcMessages, "") };
    let user_dir = glib::user_data_dir().join("locale");
    let catalog = format!("{TEXT_DOMAIN}.mo");
    let has_catalog = glib::language_names().iter().any(|language| {
        language != "C"
            && user_dir
                .join(language.as_str())
                .join("LC_MESSAGES")
                .join(&catalog)
                .is_file()
    });
    let dir = if has_catalog {
        user_dir
    } else {
        PathBuf::from("/usr/share/locale")
    };
    let bound = gettextrs::bindtextdomain(TEXT_DOMAIN, dir)
        .and_then(|_| gettextrs::bind_textdomain_codeset(TEXT_DOMAIN, "UTF-8"));
    if let Err(e) = bound {
        eprintln!("bigsound-daemon: notifications stay in English: {e}");
    }
}

/// The modules told about, kept while their fault stands.
#[derive(Default)]
struct Told(Vec<String>);

impl Told {
    /// The modules of `failed` not told about yet, from now on told; a
    /// module whose fault ended is forgotten, so failing again tells again.
    fn newly(&mut self, failed: &[String]) -> Vec<String> {
        self.0.retain(|module| failed.contains(module));
        let newly: Vec<String> = failed
            .iter()
            .filter(|module| !self.0.contains(module))
            .cloned()
            .collect();
        self.0.extend(newly.iter().cloned());
        newly
    }
}

/// Tell the desktop about each set of modules that fails, as `failures`
/// sends them (none while processing is off), until the announcer goes.
/// `shown` is the id of the notification on screen, 0 for none.
pub fn notify_failures(
    conn: &zbus::Connection,
    failures: &Receiver<Vec<String>>,
    shown: &AtomicU32,
) {
    let mut told = Told::default();
    while let Ok(failed) = failures.recv() {
        let newly = told.newly(&failed);
        if failed.is_empty() {
            let id = shown.swap(0, Ordering::AcqRel);
            if id != 0 {
                if let Err(e) = zbus::block_on(close(conn, id)) {
                    eprintln!("bigsound-daemon: withdrawing the failure notification: {e}");
                }
            }
        }
        if newly.is_empty() {
            continue;
        }
        match zbus::block_on(window_open(conn)) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => eprintln!("bigsound-daemon: whether the window is open is unknown: {e}"),
        }
        match zbus::block_on(notify(conn, shown.load(Ordering::Acquire))) {
            Ok(id) => shown.store(id, Ordering::Release),
            Err(e) => eprintln!(
                "bigsound-daemon: notifying that {} failed: {e}",
                newly.join(", ")
            ),
        }
    }
}

/// Whether the window runs: it owns its application id on the bus.
async fn window_open(conn: &zbus::Connection) -> zbus::Result<bool> {
    let bus = zbus::fdo::DBusProxy::new(conn).await?;
    Ok(bus.name_has_owner(APP_ID.try_into()?).await?)
}

fn translated(msgid: &str) -> String {
    gettextrs::dgettext(TEXT_DOMAIN, msgid)
}

/// Show the notification, in place of the one `replaces` names (0 for
/// none); its id.
async fn notify(conn: &zbus::Connection, replaces: u32) -> zbus::Result<u32> {
    let summary = translated(SUMMARY);
    let hints = HashMap::from([("desktop-entry", Variant::from(APP_ID))]);
    let reply = conn
        .call_method(
            Some(SERVER),
            SERVER_PATH,
            Some(SERVER),
            "Notify",
            &(
                "BigSound",
                replaces,
                APP_ID,
                summary.as_str(),
                translated(BODY),
                vec!["default", summary.as_str()],
                hints,
                -1_i32,
            ),
        )
        .await?;
    reply.body().deserialize()
}

async fn close(conn: &zbus::Connection, id: u32) -> zbus::Result<()> {
    conn.call_method(
        Some(SERVER),
        SERVER_PATH,
        Some(SERVER),
        "CloseNotification",
        &id,
    )
    .await?;
    Ok(())
}

/// The longest activation token passed on; tokens are short ASCII strings.
const TOKEN_LIMIT: usize = 256;

/// Open the window when the person clicks the notification `shown` names,
/// for as long as the connection lives. Any program on the session bus can
/// send these signals, and the most it gets is the window opened.
pub async fn open_window_on_click(conn: &zbus::Connection, shown: &AtomicU32) -> zbus::Result<()> {
    use futures_core::Stream;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(SERVER)
        .path(SERVER_PATH)
        .build()?;
    let mut signals = zbus::MessageStream::for_match_rule(rule, conn, None).await?;
    // The server sends it just before `ActionInvoked` (notification spec
    // 1.2), for the window to take the focus.
    let mut token: Option<String> = None;
    while let Some(signal) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut signals).poll_next(cx)).await
    {
        let signal = signal?;
        let header = signal.header();
        let Some(member) = header.member() else {
            continue;
        };
        let shown_id = shown.load(Ordering::Acquire);
        match member.as_str() {
            "ActivationToken" => {
                if let Ok((id, given)) = signal.body().deserialize::<(u32, String)>() {
                    let valid = given.len() <= TOKEN_LIMIT
                        && given.bytes().all(|byte| byte.is_ascii_graphic());
                    token = (id == shown_id && valid).then_some(given);
                }
            }
            "ActionInvoked" => {
                if let Ok((id, action)) = signal.body().deserialize::<(u32, String)>() {
                    if id != 0 && id == shown_id && action == "default" {
                        let token = token.take();
                        zruntime::unblock(move || open_window(token)).await;
                    }
                }
            }
            "NotificationClosed" => {
                if let Ok((id, _reason)) = signal.body().deserialize::<(u32, u32)>() {
                    // Dismissed or expired: nothing on screen to replace or
                    // withdraw any more.
                    let _ = shown.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Start the window beside the daemon's own executable, through the user
/// manager: a child of the daemon would inherit its sandbox, which denies
/// memory a graphics driver writes and runs. The token lets the window take
/// the focus.
fn open_window(token: Option<String>) {
    let window = match std::env::current_exe() {
        // A daemon whose file a package update replaced reads as
        // "bigsound-daemon (deleted)"; the folder is still right.
        Ok(daemon) => daemon.with_file_name("bigsound-app"),
        Err(e) => {
            eprintln!("bigsound-daemon: opening the window: own executable unknown: {e}");
            return;
        }
    };
    let mut run = command::program_command("systemd-run");
    run.args(["--user", "--collect", "--quiet"]);
    if let Some(token) = token {
        run.arg(format!("--setenv=XDG_ACTIVATION_TOKEN={token}"));
    }
    run.arg("--").arg(window);
    if let Err(e) = command::checked_output(&mut run, command::TIMEOUT) {
        eprintln!("bigsound-daemon: opening the window: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn told_once_per_standing_fault() {
        let modules =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        let mut told = Told::default();
        let steps: [(&[&str], &[&str]); 6] = [
            (&["bigloud"], &["bigloud"]),
            // The same fault standing, through other changes of state.
            (&["bigloud"], &[]),
            (&["bigeq", "bigloud"], &["bigeq"]),
            (&["bigeq"], &[]),
            // Processing off, or every graph reloaded.
            (&[], &[]),
            (&["bigloud"], &["bigloud"]),
        ];
        for (failed, newly) in steps {
            assert_eq!(told.newly(&modules(failed)), modules(newly), "{failed:?}");
        }
    }

    /// The texts are the window's msgids, translated in its catalog: a
    /// msgid the window renames would leave the notification in English.
    #[test]
    fn texts_in_the_catalog() {
        let catalog = include_str!("../../gtk-app/po/pt_BR.po");
        for msgid in [SUMMARY, BODY] {
            let entry = format!("msgid \"{msgid}\"\nmsgstr \"");
            let translated = catalog
                .split_once(&entry)
                .is_some_and(|(_, rest)| !rest.starts_with('"'));
            assert!(translated, "{msgid:?} has no translation in pt_BR.po");
        }
    }
}
