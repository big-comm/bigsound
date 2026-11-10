//! The daemon's D-Bus API as the app uses it. Every call is async and is
//! awaited on the GTK main context; zbus's helper thread does the socket
//! I/O, so GTK never waits for the daemon or for audio writes.
use serde::Deserialize;
use std::collections::HashMap;
use std::future::poll_fn;
use std::pin::Pin;
use zbus::export::futures_core::Stream;
use zbus::proxy::CacheProperties;
use zbus::{Connection, Proxy};

const SERVICE: &str = "com.bigcommunity.BigSound1";
const PATH: &str = "/com/bigcommunity/BigSound1";
const INTERFACE: &str = "com.bigcommunity.BigSound1";

/// The daemon's `GetState` reply. Keys this build does not know are
/// ignored; missing ones keep their default.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, zbus::Type)]
#[zbus(signature = "dict")]
#[serde(default)]
pub struct State {
    /// `running`, `starting`, `failed`, `masked` or `missing`.
    #[serde(with = "zbus::as_variant")]
    pub engine: String,
    /// systemd's reason for `failed` or `missing`.
    #[serde(with = "zbus::as_variant")]
    pub engine_detail: String,
    /// 0 while the BigSound sink is missing.
    #[serde(with = "zbus::as_variant")]
    pub node_id: u32,
    #[serde(with = "zbus::as_variant")]
    pub enabled: bool,
    #[serde(with = "zbus::as_variant")]
    pub profile: String,
    #[serde(with = "zbus::as_variant")]
    pub profile_modified: bool,
    #[serde(with = "zbus::as_variant")]
    pub profiles: Vec<String>,
    #[serde(with = "zbus::as_variant")]
    pub parameters: HashMap<String, f64>,
    #[serde(with = "zbus::as_variant")]
    pub devices: Vec<(String, String)>,
    #[serde(with = "zbus::as_variant")]
    pub output: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Set(&'static str, f64),
    Profile(String),
    Output(String),
    Enabled(bool),
}

/// Coalesce only consecutive slider writes. Profile/output operations are
/// ordering barriers, so a drag cannot migrate across a profile change.
pub fn coalesce(commands: Vec<Command>) -> Vec<(Vec<Command>, usize)> {
    let mut jobs = Vec::new();
    let mut sets = Vec::new();
    let mut count = 0;
    for command in commands {
        if let Command::Set(name, _) = &command {
            count += 1;
            if let Some(index) = sets
                .iter()
                .position(|item| matches!(item, Command::Set(other, _) if other == name))
            {
                sets[index] = command;
            } else {
                sets.push(command);
            }
        } else {
            if count != 0 {
                jobs.push((std::mem::take(&mut sets), count));
                count = 0;
            }
            jobs.push((vec![command], 1));
        }
    }
    if count != 0 {
        jobs.push((sets, count));
    }
    jobs
}

/// A proxy on the session bus. Its first call starts the daemon through
/// D-Bus activation if it is not running.
pub async fn connect() -> zbus::Result<Proxy<'static>> {
    let conn = Connection::session().await?;
    zbus::proxy::Builder::<Proxy<'static>>::new(&conn)
        .destination(SERVICE)
        .path(PATH)
        .interface(INTERFACE)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

pub async fn state(proxy: &Proxy<'_>) -> zbus::Result<State> {
    proxy.call("GetState", &()).await
}

pub async fn run(proxy: &Proxy<'_>, command: Command) -> zbus::Result<()> {
    match command {
        Command::Set(name, value) => proxy.call("Set", &(name, value)).await,
        Command::Profile(name) => proxy.call("ApplyProfile", &(name,)).await,
        Command::Output(name) => proxy.call("SetOutputDevice", &(name,)).await,
        Command::Enabled(enabled) => proxy.call("SetEnabled", &(enabled,)).await,
    }
}

pub async fn start_engine(proxy: &Proxy<'_>) -> zbus::Result<()> {
    proxy.call("StartEngine", &()).await
}

pub async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_burst_keeps_latest_values_and_accounts_for_every_request() {
        let jobs = coalesce(vec![
            Command::Set("bass", 0.1),
            Command::Set("clarity", 0.2),
            Command::Set("bass", 0.9),
        ]);
        assert_eq!(
            jobs,
            vec![(
                vec![Command::Set("bass", 0.9), Command::Set("clarity", 0.2)],
                3
            )]
        );
    }

    #[test]
    fn profile_and_output_are_ordering_barriers() {
        let jobs = coalesce(vec![
            Command::Set("bass", 0.1),
            Command::Set("bass", 0.2),
            Command::Profile("Cinema".into()),
            Command::Set("bass", 0.8),
            Command::Output("speakers".into()),
            Command::Set("bass", 0.9),
        ]);
        assert_eq!(jobs.len(), 5);
        assert_eq!(jobs[0], (vec![Command::Set("bass", 0.2)], 2));
        assert_eq!(jobs[1], (vec![Command::Profile("Cinema".into())], 1));
        assert_eq!(jobs[2], (vec![Command::Set("bass", 0.8)], 1));
        assert_eq!(jobs[3], (vec![Command::Output("speakers".into())], 1));
        assert_eq!(jobs[4], (vec![Command::Set("bass", 0.9)], 1));
    }
}
