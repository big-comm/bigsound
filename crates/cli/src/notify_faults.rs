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

use anyhow::{Context, Result};
use bigsound_audio::Identity;
use bigsound_core::faults;
use bigsound_core::redact;
use bigsound_core::sound::Sound;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use zbus::names::UniqueName;
use zbus::zvariant::Variant;

/// The window's application id: its desktop entry, its icon and the name it
/// owns on the session bus while it runs.
const APP_ID: &str = "com.bigcommunity.BigSound";
const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";
/// The window's gettext domain, whose catalog holds the two texts below.
const TEXT_DOMAIN: &str = "bigsound";
/// The notification's summary: the window's page that shows the failure.
const SUMMARY: &str = "Listen";
/// The label of its action that removes the marks: the window's button
/// that does the same.
const TRY_AGAIN: &str = "Try again";
/// The key of that action.
const RESET_ACTION: &str = "reset-faults";
/// Its body: the window's own sentence for a failure it cannot pin on one
/// module and one device. A fault file names neither the device nor, once
/// several modules fail, one module the sentence could start with.
const BODY: &str = "An enhancement stopped working on a device: its sound plays without it.";
/// How long `systemd-run` may take to ask the user manager for the window.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(2);

/// Read the catalog of the locale the session runs in from where the
/// window reads it ([`bigsound_core::catalog::catalog_dir`]). Only
/// messages take the locale.
///
/// # Safety
/// No other thread may run yet: `setlocale` changes the process's locale
/// without synchronization and reads the environment.
unsafe fn init_i18n() {
    // SAFETY: the caller runs this before any other thread starts.
    unsafe { gettextrs::setlocale(gettextrs::LocaleCategory::LcMessages, "") };
    let bound = gettextrs::bindtextdomain(
        TEXT_DOMAIN,
        bigsound_core::catalog::catalog_dir(TEXT_DOMAIN),
    )
    .and_then(|_| gettextrs::bind_textdomain_codeset(TEXT_DOMAIN, "UTF-8"));
    if let Err(e) = bound {
        redact::warn(&format!("notifications stay in English: {e}"));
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
                    redact::warn(&format!("a click on a notification opens nothing: {e}"));
                }
            })
            .context("spawning the click thread")?;
    }
    let mut told = Told::default();
    // The faults standing when Try again reset the marks: their instances
    // go as the graphs reload, and marking them again would keep the
    // plugins out.
    let mut reset: Vec<faults::Fault> = Vec::new();
    loop {
        let standing = faults::standing(&dir);
        let labels = not_reset(&standing, &mut reset);
        mark(identity, &labels);
        let failed = faults::modules(&labels);
        let newly = told.newly(&failed);
        // systemd starts this again while any file stands, a reset one too.
        if standing.is_empty() && shown.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        if !newly.is_empty() {
            tell(&conn, &shown, &newly);
        }
        let event = events
            .recv()
            .with_context(|| format!("the watch on {} ended", dir.display()))?;
        if let Event::TryAgain = event {
            // Read before the marks go: an instance that fails while the
            // reset runs writes a file this does not hold, and counts.
            let before = faults::standing(&dir);
            if try_again(identity, &conn, &shown) {
                reset = before;
                // What fails again is told again.
                told = Told::default();
            }
        }
    }
}

/// The labels of the `standing` faults that are not `reset`, which keeps
/// only the reset faults still standing as they were: an instance that
/// fails again writes its file anew, and counts again.
fn not_reset(standing: &[faults::Fault], reset: &mut Vec<faults::Fault>) -> Vec<String> {
    reset.retain(|fault| standing.contains(fault));
    standing
        .iter()
        .filter(|fault| !reset.contains(fault))
        .map(|fault| fault.label.clone())
        .collect()
}

/// Remove every mark, then withdraw the notification; whether the marks
/// went. A reset that fails is told on stderr and leaves the notification
/// standing.
fn try_again(identity: Identity, conn: &zbus::Connection, shown: &AtomicU32) -> bool {
    let reset = Sound::connect(identity).and_then(|mut sound| faults::reset(&mut sound));
    if let Err(e) = reset {
        redact::warn(&format!("removing the fault marks: {e}"));
        return false;
    }
    // Forgotten only once the server holds it no more: one still on screen
    // keeps its id, so its signals are still heard and the process waits for
    // it.
    let id = shown.load(Ordering::Acquire);
    if id != 0 {
        let forget = match zbus::block_on(close(conn, id)) {
            Ok(()) => true,
            Err(e) => {
                redact::warn(&format!("withdrawing the failure notification: {e}"));
                gone(&e)
            }
        };
        if forget {
            let _ = shown.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }
    true
}

/// Whether a `CloseNotification` that failed with `e` leaves no notification
/// behind: the server's own error for an id it does not hold, or the bus's
/// for a server gone. A call the bus refused or left unanswered may leave it
/// on screen; a server that leaves its name ends it in `follow_notification`.
fn gone(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(..) => true,
        zbus::Error::FDO(e) => matches!(
            **e,
            zbus::fdo::Error::Failed(_)
                | zbus::fdo::Error::ServiceUnknown(_)
                | zbus::fdo::Error::NameHasNoOwner(_)
        ),
        _ => false,
    }
}

/// Mark each of `labels` the mirror does not mark: a reset made from the
/// window removes marks this process made, and a plugin failing again after
/// it is marked again. A mark that fails is told on stderr and tried again
/// at the next change.
fn mark(identity: Identity, labels: &[String]) {
    if labels.is_empty() {
        return;
    }
    let done = Sound::connect(identity).and_then(|mut sound| {
        sound.change_mirror(|_, written| Ok(faults::mark_writes(written, labels)))
    });
    if let Err(e) = done {
        redact::warn(&format!("marking {} failed: {e}", labels.join(", ")));
    }
}

/// Show the notification for `newly`, the modules that just failed, in
/// place of the one on screen, unless the window is open.
fn tell(conn: &zbus::Connection, shown: &AtomicU32, newly: &[String]) {
    match zbus::block_on(window_open(conn)) {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => redact::warn(&format!("whether the window is open is unknown: {e}")),
    }
    match zbus::block_on(notify(conn, shown.load(Ordering::Acquire))) {
        Ok(id) => shown.store(id, Ordering::Release),
        Err(e) => redact::warn(&format!("notifying that {} failed: {e}", newly.join(", "))),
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
                    redact::warn(&format!("reading inotify events: {e}"));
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
        .sender(SERVER)
        .interface(SERVER)
        .path(SERVER_PATH)
        .build()?;
    zbus::MessageStream::for_match_rule(rule, conn, None).await
}

/// What a signal of the notification server says of the notification on
/// screen.
#[derive(Debug, PartialEq)]
enum Heard {
    /// The token the window takes the focus with, sent just before the
    /// click (notification spec 1.2); `None` for another notification's or
    /// one that is no token.
    Token(Option<String>),
    /// The person clicked it.
    Clicked,
    /// The person chose Try again.
    TryAgain,
    /// It was dismissed or expired.
    Closed,
}

/// What `signal` says of notification `shown` (0 for none), when `server`,
/// the unique name of the notification server, sent it; `None` for a
/// signal of another sender or notification, or one that says nothing.
fn heard(signal: &zbus::Message, server: Option<&UniqueName<'_>>, shown: u32) -> Option<Heard> {
    let header = signal.header();
    if server.is_none() || header.sender() != server {
        return None;
    }
    let body = signal.body();
    match header.member()?.as_str() {
        "ActivationToken" => {
            let (id, given) = body.deserialize::<(u32, String)>().ok()?;
            let valid =
                given.len() <= TOKEN_LIMIT && given.bytes().all(|byte| byte.is_ascii_graphic());
            Some(Heard::Token(
                (id != 0 && id == shown && valid).then_some(given),
            ))
        }
        "ActionInvoked" => {
            let (id, action) = body.deserialize::<(u32, String)>().ok()?;
            if id == 0 || id != shown {
                return None;
            }
            match action.as_str() {
                "default" => Some(Heard::Clicked),
                RESET_ACTION => Some(Heard::TryAgain),
                _ => None,
            }
        }
        "NotificationClosed" => {
            let (id, _reason) = body.deserialize::<(u32, u32)>().ok()?;
            (id != 0 && id == shown).then_some(Heard::Closed)
        }
        _ => None,
    }
}

/// Open the window when the person clicks the notification `shown` names,
/// and send `events` its Try again and its closing.
async fn follow_notification(
    conn: &zbus::Connection,
    shown: &AtomicU32,
    events: &mpsc::Sender<Event>,
) -> zbus::Result<()> {
    use futures_core::Stream;
    use std::pin::Pin;
    use std::task::Poll;
    let bus = zbus::fdo::DBusProxy::new(conn).await?;
    let mut signals = server_signals(conn).await?;
    let mut owners = bus
        .receive_name_owner_changed_with_args(&[(0, SERVER)])
        .await?;
    enum Next {
        Owner,
        Signal(zbus::Result<zbus::Message>),
    }
    let mut token: Option<String> = None;
    loop {
        let next = std::future::poll_fn(|cx| {
            if let Poll::Ready(change) = Pin::new(&mut owners).poll_next(cx) {
                return Poll::Ready(change.map(|_| Next::Owner));
            }
            Pin::new(&mut signals)
                .poll_next(cx)
                .map(|signal| signal.map(Next::Signal))
        })
        .await;
        let signal = match next {
            None => break,
            Some(Next::Signal(signal)) => signal?,
            // A server that leaves the name takes its notifications with
            // it, and sends no signal for them.
            Some(Next::Owner) => {
                if shown.swap(0, Ordering::AcqRel) != 0 {
                    let _ = events.send(Event::Closed);
                }
                continue;
            }
        };
        // A signal sent to this process alone passes the bus's match on
        // the sender: only the server that owns the name now counts.
        let server = bus.get_name_owner(SERVER.try_into()?).await.ok();
        let shown_id = shown.load(Ordering::Acquire);
        match heard(&signal, server.as_deref(), shown_id) {
            Some(Heard::Token(given)) => token = given,
            // This thread only reads clicks: the run blocks it for its
            // bounded time.
            Some(Heard::Clicked) => open_window(token.take()),
            Some(Heard::TryAgain) => {
                // It fails only once `run` returned, as the process ends.
                let _ = events.send(Event::TryAgain);
            }
            // Nothing on screen to replace or withdraw any more, unless
            // another notification took its place meanwhile.
            Some(Heard::Closed)
                if shown
                    .compare_exchange(shown_id, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok() =>
            {
                let _ = events.send(Event::Closed);
            }
            Some(Heard::Closed) | None => {}
        }
    }
    Ok(())
}

/// Start the window beside this executable, through the user manager: a
/// child of this process would live in the unit's control group, which
/// goes when the faults end. The token lets the window take the focus.
fn open_window(token: Option<String>) {
    let window = match bigsound_core::tool::beside("bigsound-app") {
        Ok(window) => window,
        Err(e) => {
            redact::warn(&format!("opening the window: {e}"));
            return;
        }
    };
    let Some(window) = window.to_str() else {
        redact::warn(&format!(
            "opening the window: {} is no UTF-8 path",
            window.display()
        ));
        return;
    };
    let token = token.map(|token| format!("--setenv=XDG_ACTIVATION_TOKEN={token}"));
    let mut args = vec!["--user", "--collect", "--quiet"];
    args.extend(token.as_deref());
    args.extend(["--", window]);
    if let Err(e) = bigsound_core::tool::output("systemd-run", &args, LAUNCH_TIMEOUT) {
        redact::warn(&format!("opening the window: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fault Try again reset is not marked again while its file stands as
    /// it was; written anew, by an instance failing again, it is.
    #[test]
    fn reset_fault_waits_for_new_failure() {
        let fault = |name: &str, at: u64, label: &str| faults::Fault {
            file: std::path::PathBuf::from(name),
            written: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(at)),
            label: label.to_owned(),
        };
        let mut reset = vec![fault("7-a0", 1, "big_loud")];
        let standing = [fault("7-a0", 1, "big_loud"), fault("7-b0", 2, "big_eq")];
        assert_eq!(not_reset(&standing, &mut reset), ["big_eq"]);
        let again = [fault("7-a0", 3, "big_loud")];
        assert_eq!(not_reset(&again, &mut reset), ["big_loud"]);
        assert!(reset.is_empty(), "a reset fault that changed is forgotten");
    }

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

    /// A close the server answered with an error, or the bus for a server
    /// gone, leaves nothing to wait for; one the bus refused or left
    /// unanswered may.
    #[test]
    fn failed_close_forgets_only_answered() {
        let call = zbus::Message::method_call(SERVER_PATH, "CloseNotification")
            .destination(SERVER)
            .build(&1_u32)
            .unwrap();
        let reply = |name: &str| -> zbus::Error {
            zbus::Message::error(&call.header(), name)
                .build(&())
                .unwrap()
                .into()
        };
        let cases = [
            ("org.freedesktop.Notifications.Error.Unknown", true),
            ("org.freedesktop.DBus.Error.Failed", true),
            ("org.freedesktop.DBus.Error.ServiceUnknown", true),
            ("org.freedesktop.DBus.Error.NameHasNoOwner", true),
            ("org.freedesktop.DBus.Error.NoReply", false),
            ("org.freedesktop.DBus.Error.AccessDenied", false),
            ("org.freedesktop.DBus.Error.Timeout", false),
            ("org.freedesktop.DBus.Error.TimedOut", false),
        ];
        for (name, forgotten) in cases {
            assert_eq!(gone(&reply(name)), forgotten, "{name}");
        }
        let io = zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::other("reset")));
        assert!(!gone(&io));
    }

    /// The server's signal `member` from `sender` about notification `id`:
    /// `text` its action or token.
    fn signal(sender: &str, member: &str, id: u32, text: &str) -> zbus::Message {
        let builder = zbus::Message::signal(SERVER_PATH, SERVER, member).sender(sender);
        match member {
            "NotificationClosed" => builder.build(&(id, 2_u32)),
            _ => builder.build(&(id, text)),
        }
        .unwrap()
    }

    /// Guards: security refusal: only the notification server's signals
    /// about the notification on screen act, and a token passed on is short
    /// printable ASCII.
    #[test]
    fn signals_heard_only_from_the_server() {
        const SHOWN: u32 = 5;
        let server = UniqueName::try_from(":1.7").unwrap();
        let long = "t".repeat(TOKEN_LIMIT + 1);
        let token = |text: &str| Some(Heard::Token(Some(text.to_owned())));
        let cases: [(&str, &str, u32, &str, Option<Heard>); 15] = [
            (
                ":1.7",
                "ActionInvoked",
                SHOWN,
                "default",
                Some(Heard::Clicked),
            ),
            (
                ":1.7",
                "ActionInvoked",
                SHOWN,
                RESET_ACTION,
                Some(Heard::TryAgain),
            ),
            (":1.7", "ActionInvoked", SHOWN, "other", None),
            (":1.7", "ActionInvoked", 4, "default", None),
            (":1.7", "ActionInvoked", 0, "default", None),
            (":1.9", "ActionInvoked", SHOWN, "default", None),
            (
                ":1.7",
                "ActivationToken",
                SHOWN,
                "wayland-7",
                token("wayland-7"),
            ),
            (
                ":1.7",
                "ActivationToken",
                4,
                "wayland-7",
                Some(Heard::Token(None)),
            ),
            (
                ":1.7",
                "ActivationToken",
                SHOWN,
                "a token",
                Some(Heard::Token(None)),
            ),
            (
                ":1.7",
                "ActivationToken",
                SHOWN,
                &long,
                Some(Heard::Token(None)),
            ),
            (":1.9", "ActivationToken", SHOWN, "wayland-7", None),
            (":1.7", "NotificationClosed", SHOWN, "", Some(Heard::Closed)),
            (":1.7", "NotificationClosed", 4, "", None),
            (":1.9", "NotificationClosed", SHOWN, "", None),
            (":1.7", "Other", SHOWN, "default", None),
        ];
        for (sender, member, id, text, expected) in cases {
            let signal = signal(sender, member, id, text);
            assert_eq!(
                heard(&signal, Some(&server), SHOWN),
                expected,
                "{sender} {member} {id} {text}"
            );
        }
        let click = signal(":1.7", "ActionInvoked", SHOWN, "default");
        assert_eq!(heard(&click, None, SHOWN), None, "no server owns the name");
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
        assert_eq!(watched.map(std::path::PathBuf::from), Some(dir));
    }
}
