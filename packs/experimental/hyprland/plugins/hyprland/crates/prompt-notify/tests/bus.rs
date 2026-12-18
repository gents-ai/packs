//! `NotifyPrompt` against a fake notification server on a private
//! `dbus-daemon` (skipped when `dbus-daemon` is not installed). Never touches
//! the real session bus.

#![allow(missing_docs)] // the zbus interface macro generates undocumented items

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use desktop_backend::{ConfirmPrompt, PromptOutcome, PromptRequest};
use prompt_notify::{NOTIFICATIONS, NOTIFICATIONS_PATH, NotifyPrompt};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;

struct Bus {
    child: Child,
    address: String,
    _dir: tempfile::TempDir,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn private_bus() -> Option<Bus> {
    let dir = tempfile::tempdir().ok()?;
    let mut child = Command::new("dbus-daemon")
        .arg("--config-file=/usr/share/dbus-1/session.conf")
        .arg("--nofork")
        .arg("--print-address=1")
        .arg(format!("--address=unix:dir={}", dir.path().display()))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?)
        .read_line(&mut line)
        .ok()?;
    let address = line.trim().to_owned();
    if address.is_empty() {
        let _ = child.kill();
        return None;
    }
    Some(Bus {
        child,
        address,
        _dir: dir,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reply {
    /// Click this action key shortly after `Notify`.
    Action(&'static str),
    /// Dismiss with this reason.
    Close(u32),
    /// Close at once (a server silencing the prompt).
    Silence(u32),
    /// Do nothing.
    Ignore,
}

/// `(summary, body, actions, urgency, expire_timeout)` of one `Notify`.
type Notified = (String, String, Vec<String>, Option<u8>, i32);

#[derive(Default)]
struct Log {
    notified: Vec<Notified>,
    closed: Vec<u32>,
}

struct Server {
    caps: Vec<String>,
    reply: Reply,
    next_id: u32,
    log: Arc<Mutex<Log>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    fn get_capabilities(&self) -> Vec<String> {
        self.caps.clone()
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &mut self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        _app_name: String,
        _replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        self.next_id += 1;
        let id = self.next_id;
        let urgency = hints.get("urgency").and_then(|v| u8::try_from(v).ok());
        self.log
            .lock()
            .unwrap()
            .notified
            .push((summary, body, actions, urgency, expire_timeout));
        let emitter = emitter.to_owned();
        let reply = self.reply;
        tokio::spawn(async move {
            let delay = if matches!(reply, Reply::Silence(_)) {
                0
            } else {
                50
            };
            tokio::time::sleep(Duration::from_millis(delay)).await;
            match reply {
                Reply::Silence(r) => Self::notification_closed(&emitter, id, r).await.unwrap(),
                Reply::Action(k) => Self::action_invoked(&emitter, id, k).await.unwrap(),
                Reply::Close(r) => Self::notification_closed(&emitter, id, r).await.unwrap(),
                Reply::Ignore => {}
            }
        });
        id
    }

    fn close_notification(&self, id: u32) {
        self.log.lock().unwrap().closed.push(id);
    }

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

async fn serve(bus: &Bus, caps: &[&str], reply: Reply) -> (zbus::Connection, Arc<Mutex<Log>>) {
    let log = Arc::new(Mutex::new(Log::default()));
    let server = Server {
        caps: caps.iter().map(|s| (*s).to_owned()).collect(),
        reply,
        next_id: 0,
        log: log.clone(),
    };
    let conn = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name(NOTIFICATIONS)
        .unwrap()
        .serve_at(NOTIFICATIONS_PATH, server)
        .unwrap()
        .build()
        .await
        .unwrap();
    (conn, log)
}

fn req() -> PromptRequest {
    PromptRequest {
        line: "close w3".into(),
        window_class: Some("org.gnome.Papers".into()),
        window_title: Some("A <b> & c".into()),
        target: None,
        details: vec![],
        reason: "close_window: closing a window needs confirmation".into(),
    }
}

const FULL: &[&str] = &["actions", "body", "body-markup", "persistence"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_deny_close_and_markup() {
    let Some(bus) = private_bus() else {
        eprintln!("dbus-daemon not available; skipping");
        return;
    };
    let never = || false;
    for (reply, want) in [
        (Reply::Action("allow"), PromptOutcome::Allow),
        (Reply::Action("deny"), PromptOutcome::Deny),
        (Reply::Close(2), PromptOutcome::Closed),
        (Reply::Close(1), PromptOutcome::Timeout),
    ] {
        let (_srv, log) = serve(&bus, FULL, reply).await;
        let p = NotifyPrompt::with_address(bus.address.clone())
            .with_silenced_within(Duration::from_millis(20));
        let got = p.confirm(&req(), Duration::from_secs(5), &never).await;
        assert_eq!(got, want);
        let log = log.lock().unwrap();
        let (summary, body, actions, urgency, expire) = &log.notified[0];
        assert_eq!(summary, "Agent wants to: close w3");
        assert!(body.contains("A &lt;b&gt; &amp; c"), "{body}");
        assert_eq!(actions, &["allow", "Allow", "deny", "Deny"]);
        assert_eq!((*urgency, *expire), (Some(2), 0));
        drop(_srv);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeout_and_cancel_withdraw_the_notification() {
    let Some(bus) = private_bus() else {
        return;
    };
    let (_srv, log) = serve(&bus, &["actions", "body"], Reply::Ignore).await;
    let p = NotifyPrompt::with_address(bus.address.clone());
    let never = || false;
    let t = Instant::now();
    let got = p.confirm(&req(), Duration::from_millis(300), &never).await;
    assert_eq!(got, PromptOutcome::Timeout);
    assert!(t.elapsed() < Duration::from_secs(3));
    let start = Instant::now();
    let cancel = move || start.elapsed() > Duration::from_millis(200);
    let got = p.confirm(&req(), Duration::from_secs(10), &cancel).await;
    assert_eq!(got, PromptOutcome::Cancelled);
    let log = log.lock().unwrap();
    assert_eq!(log.closed, [1, 2]);
    // Without body-markup the body is sent verbatim.
    assert!(log.notified[0].1.contains("A <b> & c"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_actions_capability_means_unavailable() {
    let Some(bus) = private_bus() else {
        return;
    };
    let (_srv, log) = serve(&bus, &["body"], Reply::Action("allow")).await;
    let p = NotifyPrompt::with_address(bus.address.clone());
    let got = p.confirm(&req(), Duration::from_secs(5), &|| false).await;
    assert!(
        matches!(&got, PromptOutcome::Unavailable(m) if m.contains("no prompt available")),
        "{got:?}"
    );
    assert!(log.lock().unwrap().notified.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_server_means_unavailable() {
    let Some(bus) = private_bus() else {
        return;
    };
    let p = NotifyPrompt::with_address(bus.address.clone());
    let got = p.confirm(&req(), Duration::from_secs(5), &|| false).await;
    assert!(matches!(got, PromptOutcome::Unavailable(_)), "{got:?}");
}

/// Another client on the bus (e.g. an agent) emits a forged `ActionInvoked`
/// for the prompt's id. It must not approve anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forged_approval_from_another_client_is_ignored() {
    let Some(bus) = private_bus() else {
        return;
    };
    let (_srv, log) = serve(&bus, FULL, Reply::Ignore).await;
    let forger = zbus::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    let log2 = log.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(30)).await;
            if !log2.lock().unwrap().notified.is_empty() {
                break;
            }
        }
        for _ in 0..5 {
            forger
                .emit_signal(
                    None::<()>,
                    NOTIFICATIONS_PATH,
                    NOTIFICATIONS,
                    "ActionInvoked",
                    &(1u32, "allow"),
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let p = NotifyPrompt::with_address(bus.address.clone());
    let got = p
        .confirm(&req(), Duration::from_millis(600), &|| false)
        .await;
    assert_eq!(got, PromptOutcome::Timeout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn immediate_close_means_silenced_not_denied() {
    let Some(bus) = private_bus() else {
        return;
    };
    let never = || false;
    for reason in [1, 2, 3] {
        let (_srv, _log) = serve(&bus, FULL, Reply::Silence(reason)).await;
        let p = NotifyPrompt::with_address(bus.address.clone());
        let got = p.confirm(&req(), Duration::from_secs(5), &never).await;
        assert_eq!(
            got,
            PromptOutcome::Unavailable(prompt_notify::SILENCED.into()),
            "reason {reason}"
        );
        drop(_srv);
    }
}
