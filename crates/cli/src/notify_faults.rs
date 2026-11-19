//! `bigsound notify-faults`, which `bigsound-faults.path` starts once a
//! plugin leaves a fault file (see [`bigsound_core::faults`]): the desktop
//! notification that a module failed and the sound plays without part of
//! the processing, and the plugin marked failed in the `bigsound-devices`
//! mirror (see [`bigsound_core::faults::mark_writes`]), so `processing.lua`
//! loads no graph holding it until the person runs `bigsound reset-faults`.
//! One notification per module that newly fails, never again while its
//! fault stands, sent through `org.freedesktop.Notifications` on the
//! session bus, and skipped while the window is open, which shows the
//! failure itself: the window is a `GApplication` and owns its application
//! id on the bus while it runs. Its default action opens the window; its
//! Try again action removes every mark, as `bigsound reset-faults` does,
//! and withdraws it.
//!
//! The process lives while a fault of a running process stands, or its
//! notification does, since the marks it made keep the graphs out after
//! the failed instances are gone: it removes the files of processes that
//! are gone, and exits once neither stands. The path unit starts it again
//! when the folder holds a file once more, a check systemd makes again
//! when this exits, so a fault that comes as it exits is not lost.
//!
//! The text comes from the window's catalog (`bigsound.mo`, domain
//! `bigsound`), by msgids the window already uses, so the command ships no
//! strings of its own to translate.

// allow-noisy-log: errors go to stderr, which the user unit sends to the journal.

use anyhow::{Context, Result};
use bigsound_audio::Identity;
use bigsound_core::faults;
use bigsound_core::sound::Sound;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use zbus::zvariant::Variant;

/// The window's application id: its desktop entry, its icon and the name it
/// owns on the session bus while it runs.
const APP_ID: &str = "com.bigcommunity.BigSound";
const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";
/// The window's gettext domain, whose catalog holds the two texts below.
const TEXT_DOMAIN: &str = "bigsound";
/// The notification's summary: the window's page that shows the failure.
const SUMMARY: &str = "Sound quality";
/// The label of its action that removes the marks: the window's button
/// that does the same.
const TRY_AGAIN: &str = "Try again";
/// The key of that action.
const RESET_ACTION: &str = "reset-faults";
/// Its body: the window's own sentence for a failure it cannot pin on one
/// module and one device. A fault file names neither the device nor, once
/// several modules fail, one module the sentence could start with.
const BODY: &str = "A module failed on a device: its sound plays without part of the processing.";
/// How long `systemd-run` may take to ask the user manager for the window.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(2);

/// Read the catalog of the locale the session runs in: the one in the
/// user's data directory (where `scripts/install.sh` puts it) when it holds
/// a language of the locale, else the system's, as the window does. Only
/// messages take the locale.
///
/// # Safety
/// No other thread may run yet: `setlocale` changes the process's locale
/// without synchronization and reads the environment.
unsafe fn init_i18n() {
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
        eprintln!("bigsound: notifications stay in English: {e}");
    }
}

/// What wakes the loop of [`run`].
enum Event {
    /// A fault file came or went.
    Folder,
    /// The person chose Try again on the notification on screen.
    TryAgain,
    /// The notification on screen was closed.
    Closed,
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

/// Mark each failed plugin and tell the desktop about each module that
/// fails while a fault stands; return once no fault and no notification
/// stands. Its PipeWire connections are made as `identity`.
///
/// # Errors
///
/// Without `XDG_RUNTIME_DIR`, a watch on the fault folder or a session bus.
pub fn run(identity: Identity) -> Result<()> {
    let dir = faults::dir().context("no XDG_RUNTIME_DIR, so no fault files to watch")?;
    // SAFETY: no thread is spawned before this line.
    unsafe { init_i18n() };
    let (events_to, events) = mpsc::channel();
    // Watched before the first reading, so no change goes unseen.
    watch(&dir, events_to.clone())?;
    let conn =
        zbus::block_on(zbus::Connection::session()).context("connecting to the session bus")?;
    // The id of the notification on screen, 0 for none.
    let shown = Arc::new(AtomicU32::new(0));
    {
        let conn = conn.clone();
        let shown = Arc::clone(&shown);
        std::thread::Builder::new()
            .name("bigsound-clicks".into())
            .spawn(move || {
                if let Err(e) = zbus::block_on(follow_notification(&conn, &shown, &events_to)) {
                    eprintln!("bigsound: a click on a notification opens nothing: {e}");
                }
            })
            .context("spawning the click thread")?;
    }
    let mut told = Told::default();
    let mut marked = Vec::new();
    loop {
        let labels = faults::read(&dir);
        // A plugin whose files are gone is marked again when it fails again.
        marked.retain(|label| labels.contains(label));
        mark(identity, &labels, &mut marked);
        let failed = faults::modules(&labels);
        let newly = told.newly(&failed);
        if failed.is_empty() && shown.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        if !newly.is_empty() {
            tell(&conn, &shown, &newly);
        }
        let event = events
            .recv()
            .with_context(|| format!("the watch on {} ended", dir.display()))?;
        if let Event::TryAgain = event {
            try_again(identity, &conn, &shown);
            // What still fails is marked and told again.
            marked.clear();
            told = Told::default();
        }
    }
}

/// Remove every mark, then withdraw the notification; a reset that fails
/// is told on stderr and leaves the notification standing.
fn try_again(identity: Identity, conn: &zbus::Connection, shown: &AtomicU32) {
    let reset = Sound::connect(identity).and_then(|mut sound| faults::reset(&mut sound));
    if let Err(e) = reset {
        eprintln!("bigsound: removing the fault marks: {e}");
        return;
    }
    let id = shown.swap(0, Ordering::AcqRel);
    if id != 0 {
        if let Err(e) = zbus::block_on(close(conn, id)) {
            eprintln!("bigsound: withdrawing the failure notification: {e}");
        }
    }
}

/// Mark each of `labels` this process has not marked yet in the mirror;
/// a mark that fails is told on stderr and tried again at the next change.
fn mark(identity: Identity, labels: &[String], marked: &mut Vec<String>) {
    let mut new: Vec<String> = labels
        .iter()
        .filter(|label| !marked.contains(label))
        .cloned()
        .collect();
    new.dedup();
    if new.is_empty() {
        return;
    }
    let done = Sound::connect(identity).and_then(|mut sound| {
        sound.change_mirror(|_, written| Ok(faults::mark_writes(written, &new)))
    });
    match done {
        Ok(()) => marked.extend(new),
        Err(e) => eprintln!("bigsound: marking {} failed: {e}", new.join(", ")),
    }
}

/// Show the notification for `newly`, the modules that just failed, in
/// place of the one on screen, unless the window is open.
fn tell(conn: &zbus::Connection, shown: &AtomicU32, newly: &[String]) {
    match zbus::block_on(window_open(conn)) {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => eprintln!("bigsound: whether the window is open is unknown: {e}"),
    }
    match zbus::block_on(notify(conn, shown.load(Ordering::Acquire))) {
        Ok(id) => shown.store(id, Ordering::Release),
        Err(e) => eprintln!("bigsound: notifying that {} failed: {e}", newly.join(", ")),
    }
}

/// Send [`Event::Folder`] to `events` whenever a fault file in `dir` comes
/// or goes; the thread that sends them runs until the process ends.
fn watch(dir: &Path, events: mpsc::Sender<Event>) -> Result<()> {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: inotify_init1 returns a new descriptor or -1; on success the
    // File owns it and closes it on drop.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("inotify_init1");
    }
    // SAFETY: `fd` is a descriptor this process just opened and owns nowhere else.
    let mut inotify = unsafe { std::fs::File::from_raw_fd(fd) };
    let mask = libc::IN_CLOSE_WRITE | libc::IN_DELETE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM;
    // SAFETY: `fd` is open and `path` a NUL-terminated string.
    if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), mask) } < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("watching {}", dir.display()));
    }
    std::thread::Builder::new()
        .name("bigsound-faults".into())
        .spawn(move || {
            let mut buffer = [0_u8; 4096];
            loop {
                if let Err(e) = inotify.read(&mut buffer) {
                    eprintln!("bigsound: reading inotify events: {e}");
                    return;
                }
                if events.send(Event::Folder).is_err() {
                    return;
                }
            }
        })
        .context("spawning the watch thread")?;
    Ok(())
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
    let try_again = translated(TRY_AGAIN);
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
                vec![
                    "default",
                    summary.as_str(),
                    RESET_ACTION,
                    try_again.as_str(),
                ],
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

/// The notification server's signals on `conn`.
async fn server_signals(conn: &zbus::Connection) -> zbus::Result<zbus::MessageStream> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(SERVER)
        .path(SERVER_PATH)
        .build()?;
    zbus::MessageStream::for_match_rule(rule, conn, None).await
}

/// Open the window when the person clicks the notification `shown` names,
/// and send `events` its Try again and its closing; any program on the bus
/// can send these signals, which do no more than the person can.
async fn follow_notification(
    conn: &zbus::Connection,
    shown: &AtomicU32,
    events: &mpsc::Sender<Event>,
) -> zbus::Result<()> {
    use futures_core::Stream;
    let mut signals = server_signals(conn).await?;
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
                let Ok((id, action)) = signal.body().deserialize::<(u32, String)>() else {
                    continue;
                };
                if id == 0 || id != shown_id {
                    continue;
                }
                if action == "default" {
                    // This thread only reads clicks: the run blocks it for
                    // its bounded time.
                    open_window(token.take());
                } else if action == RESET_ACTION {
                    // It fails only once `run` returned, as the process ends.
                    let _ = events.send(Event::TryAgain);
                }
            }
            "NotificationClosed" => {
                if let Ok((id, _reason)) = signal.body().deserialize::<(u32, u32)>() {
                    // Dismissed or expired: nothing on screen to replace or
                    // withdraw any more.
                    if shown
                        .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        let _ = events.send(Event::Closed);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Start the window beside this executable, through the user manager: a
/// child of this process would live in the unit's control group, which
/// goes when the faults end. The token lets the window take the focus.
fn open_window(token: Option<String>) {
    let window = match std::env::current_exe() {
        // An executable a package update replaced reads as
        // "bigsound (deleted)"; the folder is still right.
        Ok(command) => command.with_file_name("bigsound-app"),
        Err(e) => {
            eprintln!("bigsound: opening the window: own executable unknown: {e}");
            return;
        }
    };
    let Some(window) = window.to_str() else {
        eprintln!(
            "bigsound: opening the window: {} is no UTF-8 path",
            window.display()
        );
        return;
    };
    let token = token.map(|token| format!("--setenv=XDG_ACTIVATION_TOKEN={token}"));
    let mut args = vec!["--user", "--collect", "--quiet"];
    args.extend(token.as_deref());
    args.extend(["--", window]);
    if let Err(e) = bigsound_core::tool::output("systemd-run", &args, LAUNCH_TIMEOUT) {
        eprintln!("bigsound: opening the window: {e}");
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
            // The same fault standing, through other changes of the folder.
            (&["bigloud"], &[]),
            (&["bigeq", "bigloud"], &["bigeq"]),
            (&["bigeq"], &[]),
            // Every graph reloaded.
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
        for msgid in [SUMMARY, BODY, TRY_AGAIN] {
            let entry = format!("msgid \"{msgid}\"\nmsgstr \"");
            let translated = catalog
                .split_once(&entry)
                .is_some_and(|(_, rest)| !rest.starts_with('"'));
            assert!(translated, "{msgid:?} has no translation in pt_BR.po");
        }
    }

    /// `bigsound-faults.path` watches the folder this module reads.
    #[test]
    fn path_unit_watches_the_fault_folder() {
        let unit = include_str!("../data/bigsound-faults.path");
        let runtime = Path::new("/run/user/1000");
        let dir = runtime.join("bigsound/faults");
        let watched = unit
            .lines()
            .find_map(|line| line.strip_prefix("DirectoryNotEmpty="))
            .map(|path| path.replace("%t", "/run/user/1000"));
        assert_eq!(watched.map(PathBuf::from), Some(dir));
    }
}
