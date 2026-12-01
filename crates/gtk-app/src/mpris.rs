//! What media players say they play, over MPRIS: the title, artist, album
//! and cover, whether it is paused, what the player calls itself and its
//! icon, and play/pause, previous and next, for the strips of Programs.
//!
//! Followed only while Programs is in view: [`Players::follow`] subscribes
//! to players coming and going and to their changes, and drops the
//! subscriptions and the bus connection when the page hides. Nothing is
//! asked at intervals.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::Poll;
use zbus::export::futures_core::Stream;
use zbus::{MatchRule, MessageStream, OwnedVariant};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// The interface of the player as a program: `Identity`, `DesktopEntry`.
const ROOT: &str = "org.mpris.MediaPlayer2";
/// Most players followed; each costs a few calls when it appears.
const PLAYERS_LIMIT: usize = 64;
/// How long a title or an artist shown can be: they come from any program
/// on the session bus.
const TEXT_LIMIT: usize = 200;
/// How long an `mpris:artUrl` kept can be: a local path, percent-encoded.
const ART_URL_LIMIT: usize = 8192;
/// How long a desktop entry's name looked up can be.
const DESKTOP_ENTRY_LIMIT: usize = 255;
/// How long reading one player may take: players are read one after
/// another, and the signals wait for them.
const PLAYER_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// How many parents up a stream's process is looked for: a browser plays
/// from a child of the process that publishes its player.
const ANCESTRY: usize = 6;

/// One player, as its last signals left it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Player {
    /// The well-known name, which calls are addressed to.
    pub bus: String,
    pub pid: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// `mpris:artUrl` as sent; empty when it was longer than
    /// [`ART_URL_LIMIT`] or held a control character.
    pub art_url: String,
    pub playing: bool,
    /// Whether Previous and Next act: `CanGoPrevious`, `CanGoNext`.
    pub can_go_previous: bool,
    pub can_go_next: bool,
    /// What the player calls itself: `Identity`.
    pub identity: String,
    /// The theme icon of its desktop entry, `DesktopEntry`.
    pub icon: String,
}

/// What a strip asks of its player.
#[derive(Clone, Copy, Debug)]
pub enum Control {
    PlayPause,
    Previous,
    Next,
}

impl Control {
    /// The method of the Player interface that does it.
    fn member(self) -> &'static str {
        match self {
            Control::PlayPause => "PlayPause",
            Control::Previous => "Previous",
            Control::Next => "Next",
        }
    }
}

/// One line of text from another program, without control characters.
fn line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(TEXT_LIMIT)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The string property `name` of `properties`, if it is one.
fn string_property<'a>(
    properties: &'a HashMap<String, OwnedVariant>,
    name: &str,
) -> Option<&'a str> {
    properties
        .get(name)
        .and_then(|value| <&str>::try_from(value).ok())
}

/// A desktop entry's name as a player gives it, if it can be one: a
/// desktop file id without its `.desktop`.
fn desktop_entry(name: &str) -> Option<&str> {
    let valid = !name.is_empty()
        && name.len() <= DESKTOP_ENTRY_LIMIT
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    valid.then_some(name)
}

/// The theme icon of the installed desktop entry `entry`. Reads the
/// desktop files: off the main loop.
fn desktop_icon(entry: &str) -> Option<String> {
    let app = crate::desktop_app::app(&format!("{entry}.desktop"))?;
    let icon = app.icon()?.downcast::<gio::ThemedIcon>().ok()?;
    icon.names().first().map(|name| line(name))
}

impl Player {
    /// Take in what the Player interface's `Metadata`, `PlaybackStatus`,
    /// `CanGoPrevious` and `CanGoNext`, and the root interface's
    /// `Identity`, say, from `GetAll` or a `PropertiesChanged`.
    fn apply(&mut self, properties: &HashMap<String, OwnedVariant>) {
        if let Some(status) = string_property(properties, "PlaybackStatus") {
            self.playing = status == "Playing";
        }
        for (name, can) in [
            ("CanGoPrevious", &mut self.can_go_previous),
            ("CanGoNext", &mut self.can_go_next),
        ] {
            if let Some(value) = properties
                .get(name)
                .and_then(|value| bool::try_from(value).ok())
            {
                *can = value;
            }
        }
        if let Some(identity) = string_property(properties, "Identity") {
            self.identity = line(identity);
        }
        let Some(metadata) = properties
            .get("Metadata")
            .and_then(|metadata| metadata.try_clone().ok())
            .and_then(|metadata| HashMap::<String, OwnedVariant>::try_from(metadata).ok())
        else {
            return;
        };
        self.title = metadata
            .get("xesam:title")
            .and_then(|title| <&str>::try_from(title).ok())
            .map(line)
            .unwrap_or_default();
        // A list by the specification; some players send one string.
        let artists = metadata.get("xesam:artist").and_then(|artist| {
            <&str>::try_from(artist)
                .ok()
                .map(|one| vec![one.to_owned()])
                .or_else(|| Vec::<String>::try_from(artist.try_clone().ok()?).ok())
        });
        self.artist = line(&artists.unwrap_or_default().join(", "));
        self.album = string_property(&metadata, "xesam:album")
            .map(line)
            .unwrap_or_default();
        self.art_url = string_property(&metadata, "mpris:artUrl")
            .filter(|url| url.len() <= ART_URL_LIMIT && !url.chars().any(char::is_control))
            .unwrap_or_default()
            .to_owned();
    }
}

/// The parent of `pid`, from `/proc/PID/stat`.
#[expect(
    clippy::disallowed_methods,
    reason = "kept: /proc/PID/stat is never a FIFO"
)]
fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is in parentheses and may hold anything, spaces and
    // parentheses included: the fields after it start past the last one.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The players on the session bus, while somebody looks.
#[derive(Default)]
pub struct Players {
    /// By unique bus name, which the signals carry.
    players: RefCell<BTreeMap<String, Player>>,
    connection: RefCell<Option<zbus::Connection>>,
    task: RefCell<Option<glib::JoinHandle<()>>>,
    on_change: RefCell<Option<Box<dyn Fn()>>>,
}

impl Players {
    pub fn new() -> Rc<Self> {
        Rc::default()
    }

    /// What to call when a player comes, goes or changes.
    pub fn connect_changed(&self, listener: impl Fn() + 'static) {
        self.on_change.replace(Some(Box::new(listener)));
    }

    fn changed(&self) {
        if let Some(listener) = self.on_change.borrow().as_ref() {
            listener();
        }
    }

    /// Follow the players, or stop and forget them.
    pub fn follow(self: &Rc<Self>, on: bool) {
        if on == self.task.borrow().is_some() {
            return;
        }
        if on {
            let weak = Rc::downgrade(self);
            self.task.replace(Some(glib::spawn_future_local(async move {
                if let Err(error) = run(weak).await {
                    eprintln!("bigsound-app: media players unavailable: {error}");
                }
            })));
            return;
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.connection.replace(None);
        if !std::mem::take(&mut *self.players.borrow_mut()).is_empty() {
            self.changed();
        }
    }

    /// The player of the program whose stream `pid` plays, if one matches:
    /// published by that process or one of its parents. Of several, the one
    /// whose title is the stream's `media` name, then one playing.
    pub fn of_process(&self, pid: u32, media: &str) -> Option<Player> {
        let players = self.players.borrow();
        if players.is_empty() {
            return None;
        }
        let mut process = Some(pid);
        for _ in 0..ANCESTRY {
            let pid = process.filter(|pid| *pid > 1)?;
            let mut found: Vec<&Player> = players.values().filter(|p| p.pid == pid).collect();
            found.sort_by_key(|player| (player.title != media, !player.playing, &player.bus));
            if let Some(player) = found.first() {
                return Some((*player).clone());
            }
            process = parent(pid);
        }
        None
    }

    /// Ask the player on `bus` to play or pause, or go to the previous or
    /// the next track.
    pub fn control(&self, bus: &str, control: Control) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let bus = bus.to_owned();
        glib::spawn_future_local(async move {
            let called = connection
                .call_method(
                    Some(bus.as_str()),
                    PATH,
                    Some(PLAYER),
                    control.member(),
                    &(),
                )
                .await;
            if let Err(error) = called {
                eprintln!("bigsound-app: {bus} did not take {control:?}: {error}");
            }
        });
    }
}

/// Read one player: who owns `bus`, its process, its state, what it calls
/// itself and its icon. A player without the root interface's properties
/// is still followed, unnamed.
async fn read_player(
    connection: &zbus::Connection,
    dbus: &zbus::fdo::DBusProxy<'_>,
    bus: &str,
) -> zbus::Result<(String, Player)> {
    let name = zbus::names::BusName::try_from(bus)?;
    let owner = dbus.get_name_owner(name.clone()).await?;
    let pid = dbus.get_connection_unix_process_id(name).await?;
    let proxy = zbus::fdo::PropertiesProxy::builder(connection)
        .destination(bus)
        .path(PATH)
        .build()
        .await?;
    let properties = proxy
        .get_all(zbus::names::InterfaceName::from_static_str_unchecked(
            PLAYER,
        ))
        .await?;
    let mut player = Player {
        bus: bus.to_owned(),
        pid,
        ..Player::default()
    };
    player.apply(&properties);
    match proxy
        .get_all(zbus::names::InterfaceName::from_static_str_unchecked(ROOT))
        .await
    {
        Ok(root) => {
            player.apply(&root);
            if let Some(entry) = string_property(&root, "DesktopEntry").and_then(desktop_entry) {
                let entry = entry.to_owned();
                if let Ok(Some(icon)) = gio::spawn_blocking(move || desktop_icon(&entry)).await {
                    player.icon = icon;
                }
            }
        }
        Err(error) => eprintln!("bigsound-app: media player {bus} has no name: {error}"),
    }
    Ok((owner.to_string(), player))
}

async fn add_player(
    weak: &Weak<Players>,
    connection: &zbus::Connection,
    dbus: &zbus::fdo::DBusProxy<'_>,
    bus: &str,
) {
    match glib::future_with_timeout(PLAYER_WAIT, read_player(connection, dbus, bus)).await {
        Ok(Ok((owner, player))) => {
            if let Some(players) = weak.upgrade() {
                let mut list = players.players.borrow_mut();
                if list.len() < PLAYERS_LIMIT {
                    list.insert(owner, player);
                }
            }
        }
        Ok(Err(error)) => eprintln!("bigsound-app: media player {bus}: {error}"),
        Err(_) => eprintln!("bigsound-app: media player {bus} did not answer in {PLAYER_WAIT:?}"),
    }
}

enum Event {
    Owner(zbus::Result<zbus::Message>),
    Change(zbus::Result<zbus::Message>),
}

/// The signals of players coming and going, and of their changes.
async fn subscribe(connection: &zbus::Connection) -> zbus::Result<(MessageStream, MessageStream)> {
    let owners = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg0ns("org.mpris.MediaPlayer2")
        .build()?;
    let changes = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .path(PATH)
        .build()?;
    Ok((
        MessageStream::for_match_rule(owners, connection, None).await?,
        MessageStream::for_match_rule(changes, connection, None).await?,
    ))
}

/// Apply the PropertiesChanged `message` to the player that sent it;
/// whether that changed what the player shows.
fn apply_change(players: &Players, message: &zbus::Message) -> bool {
    let Some(sender) = message.header().sender().map(ToString::to_string) else {
        return false;
    };
    let Ok((interface, properties, _)) =
        message
            .body()
            .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
    else {
        return false;
    };
    if interface != PLAYER && interface != ROOT {
        return false;
    }
    let mut list = players.players.borrow_mut();
    let Some(player) = list.get_mut(&sender) else {
        return false;
    };
    let before = player.clone();
    player.apply(&properties);
    *player != before
}

/// Follow the NameOwnerChanged `message`: a player gone is forgotten, one
/// come or moved is read again. Whether it concerned a player; a signal
/// that does not read is skipped, not the end of following.
async fn owner_changed(
    weak: &Weak<Players>,
    connection: &zbus::Connection,
    dbus: &zbus::fdo::DBusProxy<'_>,
    message: &zbus::Message,
) -> bool {
    let Ok((name, _, new_owner)) = message.body().deserialize::<(String, String, String)>() else {
        return false;
    };
    if !name.starts_with(PREFIX) {
        return false;
    }
    if let Some(players) = weak.upgrade() {
        players
            .players
            .borrow_mut()
            .retain(|_, player| player.bus != name);
    }
    if !new_owner.is_empty() {
        add_player(weak, connection, dbus, &name).await;
    }
    true
}

/// Subscribe, read the players there, then follow both kinds of signal.
async fn run(weak: Weak<Players>) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let dbus = zbus::fdo::DBusProxy::new(&connection).await?;
    let (mut owners, mut changes) = subscribe(&connection).await?;
    match weak.upgrade() {
        Some(players) => players.connection.replace(Some(connection.clone())),
        None => return Ok(()),
    };
    for name in dbus.list_names().await? {
        if name.starts_with(PREFIX) {
            add_player(&weak, &connection, &dbus, &name).await;
        }
    }
    if let Some(players) = weak.upgrade() {
        players.changed();
    }
    loop {
        let event = poll_fn(|cx| {
            if let Poll::Ready(message) = Pin::new(&mut owners).poll_next(cx) {
                return Poll::Ready(message.map(Event::Owner));
            }
            if let Poll::Ready(message) = Pin::new(&mut changes).poll_next(cx) {
                return Poll::Ready(message.map(Event::Change));
            }
            Poll::Pending
        })
        .await;
        let Some(players) = weak.upgrade() else {
            return Ok(());
        };
        match event {
            None => return Ok(()),
            Some(Event::Owner(message)) => {
                drop(players);
                if !owner_changed(&weak, &connection, &dbus, &message?).await {
                    continue;
                }
            }
            Some(Event::Change(message)) => {
                if !apply_change(&players, &message?) {
                    continue;
                }
            }
        }
        if let Some(players) = weak.upgrade() {
            players.changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_text_is_one_line() {
        assert_eq!(line(" Song\n\u{1b}[31mred\t "), "Song  [31mred");
        assert_eq!(line(&"x".repeat(500)).len(), TEXT_LIMIT);
    }

    fn variant(value: impl Into<zbus::Variant<'static>>) -> OwnedVariant {
        OwnedVariant::try_from(value.into()).expect("a plain value converts")
    }

    #[test]
    fn player_properties_read() {
        // The fields of the MPRIS 2.2 specification, as a player sends them.
        let metadata: HashMap<String, OwnedVariant> = [
            ("xesam:title", variant("Song\n")),
            ("xesam:artist", variant(vec!["A", "B"])),
            ("xesam:album", variant("Album\u{1b}")),
            ("mpris:artUrl", variant("file:///music/cover%20art.png")),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        let properties: HashMap<String, OwnedVariant> = [
            ("PlaybackStatus", variant("Paused")),
            ("CanGoPrevious", variant(false)),
            ("CanGoNext", variant(true)),
            ("Identity", variant("Player\tOne")),
            ("Metadata", variant(metadata)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        let mut player = Player {
            playing: true,
            can_go_previous: true,
            ..Player::default()
        };
        player.apply(&properties);
        assert_eq!(
            player,
            Player {
                title: "Song".to_owned(),
                artist: "A, B".to_owned(),
                album: "Album".to_owned(),
                art_url: "file:///music/cover%20art.png".to_owned(),
                can_go_next: true,
                identity: "Player One".to_owned(),
                ..Player::default()
            }
        );
    }

    #[test]
    fn art_url_refused() {
        for url in ["x".repeat(ART_URL_LIMIT + 1), "file:///a\nb.png".to_owned()] {
            let metadata = HashMap::from([("mpris:artUrl".to_owned(), variant(url))]);
            let properties = HashMap::from([("Metadata".to_owned(), variant(metadata))]);
            let mut player = Player::default();
            player.apply(&properties);
            assert_eq!(player.art_url, "");
        }
    }

    #[test]
    fn desktop_entry_names() {
        for (name, valid) in [
            ("org.gnome.Lollypop", true),
            ("vlc", true),
            ("my_player-2", true),
            ("", false),
            (".hidden", false),
            ("../evil", false),
            ("a/b", false),
            ("spaced name", false),
        ] {
            assert_eq!(desktop_entry(name).is_some(), valid, "{name}");
        }
        assert!(desktop_entry(&"a".repeat(DESKTOP_ENTRY_LIMIT + 1)).is_none());
    }

    /// Guards: regression: players are read one after another, so a player
    /// that owns its name and never answers must not hold the others.
    #[test]
    fn frozen_player_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:tmpdir={}</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut daemon = std::process::Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("dbus-daemon runs");
        let mut address = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(daemon.stdout.take().unwrap()),
            &mut address,
        )
        .unwrap();
        let name = "org.mpris.MediaPlayer2.frozen";
        let read = glib::MainContext::new().block_on(async {
            // A connection with a name and no object server answers no call.
            let _frozen = zbus::connection::Builder::address(address.trim())
                .name(name)
                .build()
                .await?;
            let connection = zbus::connection::Builder::address(address.trim())
                .build()
                .await?;
            let dbus = zbus::fdo::DBusProxy::new(&connection).await?;
            let players = Players::new();
            let added = glib::future_with_timeout(
                std::time::Duration::from_secs(10),
                add_player(&Rc::downgrade(&players), &connection, &dbus, name),
            )
            .await;
            zbus::Result::Ok((added, players.players.borrow().len()))
        });
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        assert_eq!(read.unwrap(), (Ok(()), 0));
    }

    #[test]
    fn parent_of_this_process() {
        let me = std::process::id();
        assert_eq!(parent(me), Some(std::os::unix::process::parent_id()));
    }
}
