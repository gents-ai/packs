//! Session checks outside the compositor: the Wayland socket, the session
//! bus, the accessibility bus flag and the logind lock hint. Everything here
//! is read-only; in particular the a11y flag is reported, never changed.

use std::os::unix::fs::FileTypeExt;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use desktop_backend::{SessionProbe, check};
use desktop_core::protocol::{CheckStatus, DoctorCheck};
use tokio::sync::Mutex;
use tokio::time::timeout;
use zbus::Connection;
use zbus::zvariant::OwnedObjectPath;

const DBUS_TIMEOUT: Duration = Duration::from_secs(2);

/// The production [`SessionProbe`] (zbus).
pub struct DbusSession {
    runtime_dir: PathBuf,
    system: Mutex<Option<Connection>>,
}

impl DbusSession {
    /// A probe looking for Wayland sockets in `runtime_dir`.
    pub fn new(runtime_dir: PathBuf) -> Self {
        Self {
            runtime_dir,
            system: Mutex::new(None),
        }
    }

    fn wayland(&self) -> DoctorCheck {
        let name = "wayland_socket";
        let preferred = std::env::var("WAYLAND_DISPLAY").ok();
        let mut sockets: Vec<String> = std::fs::read_dir(&self.runtime_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_socket()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("wayland-"))
            .collect();
        sockets.sort_by_key(|n| Some(n) != preferred.as_ref());
        let live: Vec<&String> = sockets
            .iter()
            .filter(|n| std::os::unix::net::UnixStream::connect(self.runtime_dir.join(n)).is_ok())
            .collect();
        match (live.first(), sockets.is_empty()) {
            (Some(n), _) => check(
                name,
                CheckStatus::Ok,
                format!("{} is live", self.runtime_dir.join(n).display()),
            ),
            (None, true) => check(
                name,
                CheckStatus::Fail,
                format!(
                    "no wayland-* socket in {}; is a Wayland session running?",
                    self.runtime_dir.display()
                ),
            ),
            (None, false) => check(
                name,
                CheckStatus::Fail,
                format!(
                    "{} socket(s) found but none accepts connections",
                    sockets.len()
                ),
            ),
        }
    }

    async fn system_bus(&self) -> zbus::Result<Connection> {
        let mut guard = self.system.lock().await;
        if let Some(c) = guard.as_ref() {
            return Ok(c.clone());
        }
        let c = Connection::system().await?;
        *guard = Some(c.clone());
        Ok(c)
    }

    async fn logind_locked(&self) -> zbus::Result<Option<bool>> {
        let conn = self.system_bus().await?;
        let user = zbus::Proxy::new(
            &conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1/user/self",
            "org.freedesktop.login1.User",
        )
        .await?;
        let (id, path): (String, OwnedObjectPath) = user.get_property("Display").await?;
        if id.is_empty() {
            return Ok(None);
        }
        let session = zbus::Proxy::new(
            &conn,
            "org.freedesktop.login1",
            path,
            "org.freedesktop.login1.Session",
        )
        .await?;
        Ok(Some(session.get_property::<bool>("LockedHint").await?))
    }

    async fn a11y_enabled(conn: &Connection) -> zbus::Result<bool> {
        let p = zbus::Proxy::new(conn, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Status").await?;
        p.get_property::<bool>("IsEnabled").await
    }

    async fn bus_checks(&self) -> Vec<DoctorCheck> {
        let conn = match timeout(DBUS_TIMEOUT, Connection::session()).await {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                return vec![
                    check(
                        "session_bus",
                        CheckStatus::Fail,
                        format!("cannot connect: {e}"),
                    ),
                    check("a11y", CheckStatus::Skipped, "needs the session bus"),
                ];
            }
            Err(_) => {
                return vec![
                    check("session_bus", CheckStatus::Fail, "connecting timed out"),
                    check("a11y", CheckStatus::Skipped, "needs the session bus"),
                ];
            }
        };
        let bus = check(
            "session_bus",
            CheckStatus::Ok,
            format!(
                "connected as {}",
                conn.unique_name().map_or("?".into(), ToString::to_string)
            ),
        );
        let a11y = match timeout(DBUS_TIMEOUT, Self::a11y_enabled(&conn)).await {
            Ok(Ok(true)) => check(
                "a11y",
                CheckStatus::Ok,
                "org.a11y.Status.IsEnabled = true; apps started before it was enabled are not observable until restarted",
            ),
            Ok(Ok(false)) => check(
                "a11y",
                CheckStatus::Warn,
                "accessibility is disabled; enable it with `busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true`, then restart the apps to observe",
            ),
            Ok(Err(e)) => check(
                "a11y",
                CheckStatus::Fail,
                format!("cannot read org.a11y.Status.IsEnabled: {e} (is at-spi2-core installed?)"),
            ),
            Err(_) => check(
                "a11y",
                CheckStatus::Fail,
                "reading org.a11y.Status.IsEnabled timed out",
            ),
        };
        vec![bus, a11y]
    }
}

#[async_trait]
impl SessionProbe for DbusSession {
    async fn locked(&self) -> Option<bool> {
        match timeout(DBUS_TIMEOUT, self.logind_locked()).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                tracing::debug!("logind lock query failed: {e}");
                *self.system.lock().await = None;
                None
            }
            Err(_) => None,
        }
    }

    async fn doctor(&self) -> Vec<DoctorCheck> {
        let mut checks = vec![self.wayland()];
        checks.extend(self.bus_checks().await);
        checks.push(match self.locked().await {
            Some(false) => check("session_lock", CheckStatus::Ok, "unlocked (logind LockedHint)"),
            Some(true) => check("session_lock", CheckStatus::Warn, "session is locked (logind LockedHint); act is refused while locked"),
            None => check(
                "session_lock",
                CheckStatus::Warn,
                "lock state unknown: no logind graphical session for this user (Hyprland IPC has no lock query)",
            ),
        });
        checks
    }
}
