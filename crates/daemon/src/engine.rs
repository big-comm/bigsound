//! The audio engine is the `bigsound-filter-chain.service` user unit; its
//! state comes from the systemd user manager, which signals every change.
use std::future::{poll_fn, Future};
use std::pin::Pin;
use zbus::export::futures_core::Stream;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, Proxy};

pub const UNIT: &str = "bigsound-filter-chain.service";
const SYSTEMD: &str = "org.freedesktop.systemd1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    Running,
    Starting,
    Failed,
    Masked,
    Missing,
}

impl Engine {
    pub fn as_str(self) -> &'static str {
        match self {
            Engine::Running => "running",
            Engine::Starting => "starting",
            Engine::Failed => "failed",
            Engine::Masked => "masked",
            Engine::Missing => "missing",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Status {
    pub engine: Engine,
    /// systemd's reason: the service `Result` of a failed unit (`exit-code`,
    /// `start-limit-hit`, ...), `inactive` for a stopped one, the
    /// `LoadState` of a missing one.
    pub detail: String,
}

impl Status {
    pub fn new(engine: Engine, detail: &str) -> Self {
        Self {
            engine,
            detail: detail.to_string(),
        }
    }

    fn from_unit(load_state: &str, active_state: &str, result: &str) -> Self {
        match (load_state, active_state) {
            ("masked", _) => Self::new(Engine::Masked, ""),
            ("loaded", "active" | "reloading" | "refreshing") => Self::new(Engine::Running, ""),
            ("loaded", "activating" | "deactivating") => Self::new(Engine::Starting, ""),
            ("loaded", "failed") => Self::new(Engine::Failed, result),
            ("loaded", _) => Self::new(Engine::Failed, "inactive"),
            (load_state, _) => Self::new(Engine::Missing, load_state),
        }
    }
}

async fn manager(conn: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        conn,
        SYSTEMD,
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .await
}

async fn property(
    conn: &Connection,
    unit: &OwnedObjectPath,
    interface: &'static str,
    name: &str,
) -> zbus::Result<String> {
    zbus::proxy::Builder::<Proxy<'_>>::new(conn)
        .destination(SYSTEMD)
        .path(unit.as_ref())
        .interface(interface)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?
        .get_property(name)
        .await
}

async fn read(conn: &Connection, unit: &OwnedObjectPath) -> zbus::Result<Status> {
    const UNIT_INTERFACE: &str = "org.freedesktop.systemd1.Unit";
    let load_state = property(conn, unit, UNIT_INTERFACE, "LoadState").await?;
    let active_state = property(conn, unit, UNIT_INTERFACE, "ActiveState").await?;
    let result = if active_state == "failed" {
        property(conn, unit, "org.freedesktop.systemd1.Service", "Result").await?
    } else {
        String::new()
    };
    Ok(Status::from_unit(&load_state, &active_state, &result))
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// Report the unit's state now and after every change, until the
/// connection closes. Without a systemd user manager the engine is
/// reported missing.
pub async fn watch<F: Future<Output = ()>>(conn: &Connection, mut report: impl FnMut(Status) -> F) {
    if let Err(error) = follow(conn, &mut report).await {
        eprintln!("bigsound-daemon: cannot follow {UNIT}: {error}");
        report(Status::new(Engine::Missing, "no systemd user manager")).await;
    }
}

async fn follow<F: Future<Output = ()>>(
    conn: &Connection,
    report: &mut impl FnMut(Status) -> F,
) -> zbus::Result<()> {
    let systemd = manager(conn).await?;
    // systemd sends unit signals only to subscribed clients.
    systemd.call::<_, _, ()>("Subscribe", &()).await?;
    let unit: OwnedObjectPath = systemd.call("LoadUnit", &(UNIT,)).await?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .path(unit.as_ref())
        .build()?;
    let mut changes = MessageStream::for_match_rule(rule, conn, None).await?;
    let mut last = None;
    loop {
        let status = read(conn, &unit).await?;
        if last.as_ref() != Some(&status) {
            report(status.clone()).await;
            last = Some(status);
        }
        if next(&mut changes).await.is_none() {
            return Ok(());
        }
    }
}

/// Clear a failure, then start the unit as `systemctl --user start` does.
pub async fn start(conn: &Connection) -> zbus::Result<()> {
    let systemd = manager(conn).await?;
    match systemd.call::<_, _, ()>("ResetFailedUnit", &(UNIT,)).await {
        // A unit systemd has unloaded has no failure to clear.
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" => {}
        other => other?,
    }
    let _job: OwnedObjectPath = systemd.call("StartUnit", &(UNIT, "replace")).await?;
    Ok(())
}
