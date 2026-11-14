//! What media players say they play, over MPRIS: the title and artist,
//! whether it is paused, and play/pause, for the strips of Programas.
//!
//! Followed only while Programas is in view: [`Players::follow`] subscribes
//! to players coming and going and to their changes, and drops the
//! subscriptions and the bus connection when the page hides. Nothing is
//! asked at intervals.

// allow-noisy-log: failures go to stderr, which the session sends to the journal.

use gtk::glib;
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
/// Most players followed; each costs a few calls when it appears.
const PLAYERS_LIMIT: usize = 64;
/// How long a title or an artist shown can be: they come from any program
/// on the session bus.
const TEXT_LIMIT: usize = 200;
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
    pub playing: bool,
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

impl Player {
    /// Take in what `Metadata` and `PlaybackStatus` say, from `GetAll` or a
    /// `PropertiesChanged`.
    fn apply(&mut self, properties: &HashMap<String, OwnedVariant>) {
        if let Some(status) = properties
            .get("PlaybackStatus")
            .and_then(|status| <&str>::try_from(status).ok())
        {
            self.playing = status == "Playing";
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
    }
}

/// The parent of `pid`, from `/proc/PID/stat`.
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

    /// Ask the player on `bus` to play or pause.
    pub fn play_pause(&self, bus: &str) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let bus = bus.to_owned();
        glib::spawn_future_local(async move {
            let called = connection
                .call_method(Some(bus.as_str()), PATH, Some(PLAYER), "PlayPause", &())
                .await;
            if let Err(error) = called {
                eprintln!("bigsound-app: {bus} did not play or pause: {error}");
            }
        });
    }
}

/// Read one player: who owns `bus`, its process and its state.
async fn read_player(
    connection: &zbus::Connection,
    dbus: &zbus::fdo::DBusProxy<'_>,
    bus: &str,
) -> zbus::Result<(String, Player)> {
    let name = zbus::names::BusName::try_from(bus)?;
    let owner = dbus.get_name_owner(name.clone()).await?;
    let pid = dbus.get_connection_unix_process_id(name).await?;
    let properties = zbus::fdo::PropertiesProxy::builder(connection)
        .destination(bus)
        .path(PATH)
        .build()
        .await?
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
    Ok((owner.to_string(), player))
}

async fn add_player(
    weak: &Weak<Players>,
    connection: &zbus::Connection,
    dbus: &zbus::fdo::DBusProxy<'_>,
    bus: &str,
) {
    match read_player(connection, dbus, bus).await {
        Ok((owner, player)) => {
            if let Some(players) = weak.upgrade() {
                let mut list = players.players.borrow_mut();
                if list.len() < PLAYERS_LIMIT {
                    list.insert(owner, player);
                }
            }
        }
        Err(error) => eprintln!("bigsound-app: media player {bus}: {error}"),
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
    if interface != PLAYER {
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

    #[test]
    fn parent_of_this_process() {
        let me = std::process::id();
        assert_eq!(parent(me), Some(std::os::unix::process::parent_id()));
    }
}
