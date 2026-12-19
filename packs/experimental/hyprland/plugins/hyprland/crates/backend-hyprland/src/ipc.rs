//! Request client for `.socket.sock`: one connection per request, with
//! timeouts and re-discovery when the instance disappears.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::discovery::{self, DiscoveryError, Instance};
use crate::lua::{Dispatch, LuaError, Syntax};
use crate::models::{self, Bind, Client, CursorPos, Monitor, Status, Version, Workspace};

/// Largest reply accepted from Hyprland.
pub const MAX_REPLY_BYTES: u64 = 16 << 20;

/// Why an IPC call failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IpcError {
    /// No live instance.
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
    /// Connecting to the socket failed.
    #[error("cannot connect to {path}: {err}")]
    Connect {
        /// Socket path.
        path: String,
        /// OS error.
        err: String,
    },
    /// Reading or writing the socket failed.
    #[error("socket I/O failed: {0}")]
    Io(String),
    /// The compositor did not answer in time.
    #[error("Hyprland did not answer {0:?} in time")]
    Timeout(String),
    /// A dispatch or command was answered with something other than `ok`.
    #[error("Hyprland refused the request: {0}")]
    Refused(String),
    /// A JSON reply did not parse.
    #[error("unexpected reply to {query}: {err}")]
    Parse {
        /// The query.
        query: String,
        /// Parser error.
        err: String,
    },
    /// The dispatch could not be encoded.
    #[error(transparent)]
    Encode(#[from] LuaError),
}

impl IpcError {
    /// True when Hyprland is not reachable (as opposed to answering badly).
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Discovery(_) | Self::Connect { .. } | Self::Io(_) | Self::Timeout(_)
        )
    }
}

/// Finds and caches the live instance; [`Locator::forget`] forces re-discovery.
#[derive(Debug)]
pub struct Locator {
    runtime_dir: PathBuf,
    connect_timeout: Duration,
    current: Mutex<Option<Instance>>,
}

impl Locator {
    /// A locator searching `runtime_dir/hypr/*`.
    pub fn new(runtime_dir: PathBuf) -> Self {
        Self {
            runtime_dir,
            connect_timeout: Duration::from_millis(500),
            current: Mutex::new(None),
        }
    }

    /// A locator for the current user's runtime dir.
    pub fn from_env() -> Self {
        Self::new(discovery::runtime_dir())
    }

    /// The runtime directory searched.
    pub fn runtime_dir(&self) -> &std::path::Path {
        &self.runtime_dir
    }

    /// The cached instance, discovering one when none is cached.
    pub async fn instance(&self) -> Result<Instance, DiscoveryError> {
        let mut cur = self.current.lock().await;
        if let Some(i) = cur.as_ref() {
            return Ok(i.clone());
        }
        let found = discovery::discover(&self.runtime_dir, self.connect_timeout).await?;
        *cur = Some(found.clone());
        Ok(found)
    }

    /// Drops the cached instance (after a connection failure).
    pub async fn forget(&self) {
        *self.current.lock().await = None;
    }
}

/// Client for Hyprland's request socket.
#[derive(Debug)]
pub struct HyprClient {
    locator: Arc<Locator>,
    timeout: Duration,
    syntax: Mutex<Option<(String, Syntax)>>,
}

impl HyprClient {
    /// A client using `locator`, with a 2 s per-request timeout.
    pub fn new(locator: Arc<Locator>) -> Self {
        Self {
            locator,
            timeout: Duration::from_secs(2),
            syntax: Mutex::new(None),
        }
    }

    /// Overrides the per-request timeout.
    pub fn with_timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }

    /// The instance locator (shared with the event stream).
    pub fn locator(&self) -> &Arc<Locator> {
        &self.locator
    }

    /// Sends one raw request and returns the reply text. Re-discovers the
    /// instance once when the cached one no longer accepts connections.
    pub async fn request(&self, cmd: &str) -> Result<String, IpcError> {
        let inst = self.locator.instance().await?;
        match self.send(&inst, cmd).await {
            Err(IpcError::Connect { .. }) => {
                self.locator.forget().await;
                let inst = self.locator.instance().await?;
                self.send(&inst, cmd).await
            }
            other => other,
        }
    }

    async fn send(&self, inst: &Instance, cmd: &str) -> Result<String, IpcError> {
        let path = inst.request_socket();
        let mut sock = match timeout(self.timeout, UnixStream::connect(&path)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                return Err(IpcError::Connect {
                    path: path.display().to_string(),
                    err: e.to_string(),
                });
            }
            Err(_) => return Err(IpcError::Timeout(cmd.to_owned())),
        };
        let io = async {
            sock.write_all(cmd.as_bytes()).await?;
            let mut buf = Vec::new();
            (&mut sock)
                .take(MAX_REPLY_BYTES)
                .read_to_end(&mut buf)
                .await?;
            Ok::<_, std::io::Error>(buf)
        };
        match timeout(self.timeout, io).await {
            Ok(Ok(buf)) => Ok(String::from_utf8_lossy(&buf).into_owned()),
            Ok(Err(e)) => Err(IpcError::Io(e.to_string())),
            Err(_) => Err(IpcError::Timeout(cmd.to_owned())),
        }
    }

    /// Runs `j/<what>` and parses the JSON reply.
    pub async fn query<T: DeserializeOwned>(&self, what: &str) -> Result<T, IpcError> {
        let raw = self.request(&format!("j/{what}")).await?;
        models::parse(&raw).map_err(|e| IpcError::Parse {
            query: what.to_owned(),
            err: format!(
                "{e}; reply starts with {:?}",
                raw.chars().take(80).collect::<String>()
            ),
        })
    }

    /// `j/clients`.
    pub async fn clients(&self) -> Result<Vec<Client>, IpcError> {
        self.query("clients").await
    }

    /// `j/activewindow`; `None` when nothing is focused (Hyprland replies `{}`).
    pub async fn active_window(&self) -> Result<Option<Client>, IpcError> {
        let c: Client = self.query("activewindow").await?;
        Ok((!c.address.is_empty()).then_some(c))
    }

    /// `j/activeworkspace`.
    pub async fn active_workspace(&self) -> Result<Workspace, IpcError> {
        self.query("activeworkspace").await
    }

    /// `j/workspaces`.
    pub async fn workspaces(&self) -> Result<Vec<Workspace>, IpcError> {
        self.query("workspaces").await
    }

    /// `j/monitors`.
    pub async fn monitors(&self) -> Result<Vec<Monitor>, IpcError> {
        self.query("monitors").await
    }

    /// `j/binds`.
    pub async fn binds(&self) -> Result<Vec<Bind>, IpcError> {
        self.query("binds").await
    }

    /// `j/version`.
    pub async fn version(&self) -> Result<Version, IpcError> {
        self.query("version").await
    }

    /// `j/cursorpos`.
    pub async fn cursor_pos(&self) -> Result<CursorPos, IpcError> {
        self.query("cursorpos").await
    }

    /// `j/status`; `None` on builds without it (pre-Lua Hyprland).
    pub async fn status(&self) -> Result<Option<Status>, IpcError> {
        match self.query::<Status>("status").await {
            Ok(s) => Ok(Some(s)),
            Err(IpcError::Parse { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Dispatch syntax of the running instance, detected once per instance:
    /// Lua when `j/status` reports `configProvider: lua`, classic otherwise
    /// (hyprlang config, or a build whose `status` reply is not JSON).
    pub async fn syntax(&self) -> Result<Syntax, IpcError> {
        let sig = self.locator.instance().await?.signature;
        if let Some((s, syn)) = self.syntax.lock().await.as_ref()
            && *s == sig
        {
            return Ok(*syn);
        }
        let syn = syntax_from_status(self.status().await?.as_ref());
        *self.syntax.lock().await = Some((sig, syn));
        Ok(syn)
    }

    /// Issues a dispatch in the instance's syntax; only an `ok` reply is success.
    pub async fn dispatch(&self, d: &Dispatch) -> Result<(), IpcError> {
        let cmd = d.render(self.syntax().await?)?;
        check_ok(&self.request(&cmd).await?)
    }
}

/// Chooses the dispatch syntax from a `j/status` reply.
pub fn syntax_from_status(status: Option<&Status>) -> Syntax {
    match status.and_then(|s| s.config_provider.as_deref()) {
        Some(p) if p.eq_ignore_ascii_case("lua") => Syntax::Lua,
        _ => Syntax::Classic,
    }
}

/// `ok` (or, for batches, only `ok` tokens) is success; anything else is an
/// error carrying the reply text.
pub fn check_ok(reply: &str) -> Result<(), IpcError> {
    let mut tokens = reply.split_whitespace().peekable();
    if tokens.peek().is_some() && tokens.all(|t| t == "ok") {
        Ok(())
    } else {
        Err(IpcError::Refused(reply.trim().to_owned()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::discovery::REQUEST_SOCKET;
    use tokio::net::UnixListener;

    /// A fake Hyprland request socket answering from a closure; returns the
    /// runtime dir guard and a log of received requests.
    pub(crate) fn fake_hypr(
        answer: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> (tempfile::TempDir, Arc<std::sync::Mutex<Vec<String>>>) {
        let rt = tempfile::tempdir().unwrap();
        let dir = rt.path().join("hypr/sig_test");
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(dir.join(REQUEST_SOCKET)).unwrap();
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log2 = log.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0; 8192];
                // Discovery probes connect and hang up without a request.
                let n = s.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let reply = answer(&req);
                log2.lock().unwrap().push(req);
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        (rt, log)
    }

    fn answer(req: &str) -> String {
        let fx = |name: &str| {
            std::fs::read_to_string(format!(
                "{}/tests/fixtures/{name}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap()
        };
        match req {
            "j/status" => fx("status"),
            "j/clients" => fx("clients"),
            "j/version" => fx("version"),
            "dispatch hl.dsp.no_op()" => "ok".into(),
            r if r.starts_with("dispatch ") => "error: unknown dispatcher".into(),
            _ => "unknown request".into(),
        }
    }

    #[tokio::test]
    async fn queries_and_lua_dispatch() {
        let (rt, log) = fake_hypr(answer);
        let c = HyprClient::new(Arc::new(Locator::new(rt.path().into())));
        assert_eq!(c.version().await.unwrap().display(), "0.56.2");
        assert!(!c.clients().await.unwrap().is_empty());
        assert_eq!(c.syntax().await.unwrap(), Syntax::Lua);
        c.dispatch(&Dispatch::NoOp).await.unwrap();
        let err = c
            .dispatch(&Dispatch::ToggleSpecial {
                name: "gents".into(),
            })
            .await
            .unwrap_err();
        assert_eq!(err, IpcError::Refused("error: unknown dispatcher".into()));
        assert!(matches!(c.monitors().await, Err(IpcError::Parse { .. })));
        let log = log.lock().unwrap();
        assert_eq!(
            log.iter().filter(|r| *r == "j/status").count(),
            1,
            "syntax is cached"
        );
        assert!(log.contains(&r#"dispatch hl.dsp.workspace.toggle_special("gents")"#.to_owned()));
    }

    #[tokio::test]
    async fn classic_fallback_when_status_is_not_json() {
        let (rt, log) = fake_hypr(|req| match req {
            "j/status" => "unknown request".into(),
            _ => "ok".into(),
        });
        let c = HyprClient::new(Arc::new(Locator::new(rt.path().into())));
        assert_eq!(c.syntax().await.unwrap(), Syntax::Classic);
        let w = "0xabc".parse().unwrap();
        c.dispatch(&Dispatch::Focus { window: w }).await.unwrap();
        assert!(
            log.lock()
                .unwrap()
                .contains(&"dispatch focuswindow address:0xabc".to_owned())
        );
    }

    #[tokio::test]
    async fn rediscovers_after_restart_and_reports_unavailable() {
        let (rt, _) = fake_hypr(|_| "{}".into());
        let loc = Arc::new(Locator::new(rt.path().into()));
        let c = HyprClient::new(loc.clone()).with_timeout(Duration::from_millis(300));
        c.request("j/version").await.unwrap();
        // Simulate a Hyprland restart: the old instance vanishes, a new one appears.
        std::fs::remove_dir_all(rt.path().join("hypr/sig_test")).unwrap();
        let new_dir = rt.path().join("hypr/sig_new");
        std::fs::create_dir_all(&new_dir).unwrap();
        let l = UnixListener::bind(new_dir.join(REQUEST_SOCKET)).unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                if s.read(&mut [0; 64]).await.unwrap_or(0) > 0 {
                    let _ = s.write_all(b"ok").await;
                }
            }
        });
        assert_eq!(c.request("dispatch x").await.unwrap(), "ok");
        assert_eq!(loc.instance().await.unwrap().signature, "sig_new");
        std::fs::remove_dir_all(&new_dir).unwrap();
        let err = c.request("j/version").await.unwrap_err();
        assert!(err.is_unavailable(), "{err}");
    }

    #[test]
    fn ok_replies() {
        assert!(check_ok("ok").is_ok());
        assert!(check_ok("ok\n\nok\n").is_ok());
        for bad in ["", "ok error", "Invalid dispatcher", "error: x"] {
            assert!(check_ok(bad).is_err(), "{bad:?}");
        }
        let lua = Status {
            config_provider: Some("lua".into()),
            backend: None,
        };
        assert_eq!(syntax_from_status(Some(&lua)), Syntax::Lua);
        assert_eq!(syntax_from_status(None), Syntax::Classic);
        assert_eq!(
            syntax_from_status(Some(&Status::default())),
            Syntax::Classic
        );
    }
}
