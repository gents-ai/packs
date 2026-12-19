//! The Hyprland-layer confirmation prompt (design §6 "Prompt flow"): a
//! freedesktop notification with **Allow** and **Deny** actions.
//!
//! Flow of [`NotifyPrompt::confirm`]:
//! 1. Resolve the unique bus name that owns `org.freedesktop.Notifications`
//!    and talk only to it. Signals are subscribed with that unique name as
//!    `sender` (the bus daemon enforces it) and checked again on receipt, so
//!    no other client on the session bus (an agent included) can forge an
//!    `ActionInvoked` that approves anything.
//! 2. `GetCapabilities` must contain `actions`; otherwise the prompt is
//!    [`PromptOutcome::Unavailable`] (the layer-shell fallback is a TODO).
//! 3. Subscribe to `ActionInvoked` / `NotificationClosed`, then `Notify` with
//!    critical urgency, no expiry, and the body markup-escaped when the server
//!    supports `body-markup`.
//! 4. Wait for this id's `allow` / `deny` action or its close, the timeout,
//!    or the caller's cancel check. On timeout or cancel the notification is
//!    withdrawn with `CloseNotification`.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use desktop_backend::{ConfirmPrompt, PromptOutcome, PromptRequest};
use futures_util::StreamExt;
use tokio::sync::Mutex;
use zbus::names::{BusName, OwnedUniqueName};
use zbus::zvariant::Value;

/// Well-known name of the notification server.
pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
/// Object path of the notification server.
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
/// Action key for Allow.
pub const ALLOW: &str = "allow";
/// Action key for Deny.
pub const DENY: &str = "deny";
/// Application name shown by the notifier.
pub const APP_NAME: &str = "gents-desktop";
/// Longest line shown in the summary before it is shortened.
pub const MAX_LINE_CHARS: usize = 160;
/// Longest single body field before it is shortened.
pub const MAX_FIELD_CHARS: usize = 200;
/// How often the cancel check runs while waiting.
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// Budget for each D-Bus call.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// A close this soon after `Notify` cannot be the operator: the server
/// silenced the prompt (Do Not Disturb, a fullscreen window) and filed it away.
pub const SILENCED_WITHIN: Duration = Duration::from_millis(1000);
/// What [`PromptOutcome::Unavailable`] says when the server silenced the prompt.
pub const SILENCED: &str = "the desktop silenced the confirmation prompt (Do Not Disturb or a fullscreen window?); nothing was done. Turn Do Not Disturb off and ask again";

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
trait Notifications {
    /// `GetCapabilities`.
    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    /// `Notify`.
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    /// `CloseNotification`.
    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    /// `ActionInvoked` signal.
    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    /// `NotificationClosed` signal.
    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

/// Escapes `&`, `<`, `>`, `"` and `'` for the notification body markup subset.
pub fn escape_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Shortens `s` to at most `max` characters (with `…`) and replaces control
/// characters (newlines included) with spaces, so a field cannot fake extra
/// body lines.
pub fn clip(s: &str, max: usize) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// The notification summary (plain text by spec).
pub fn summary(req: &PromptRequest) -> String {
    format!("Agent wants to: {}", clip(&req.line, MAX_LINE_CHARS))
}

/// The notification body: window class and title, target, reason. Escaped
/// when the server interprets markup.
pub fn body(req: &PromptRequest, markup: bool) -> String {
    let mut lines = Vec::new();
    match (&req.window_class, &req.window_title) {
        (Some(c), Some(t)) => lines.push(format!("Window: {c} — {t}")),
        (Some(c), None) => lines.push(format!("Window: {c}")),
        (None, Some(t)) => lines.push(format!("Window: {t}")),
        (None, None) => {}
    }
    if let Some(t) = &req.target {
        lines.push(format!("Target: {t}"));
    }
    lines.extend(req.details.iter().cloned());
    lines.push(format!("Reason: {}", req.reason));
    lines.push("Allow runs this one action; Deny or dismiss refuses it.".into());
    let text = lines
        .iter()
        .map(|l| clip(l, MAX_FIELD_CHARS))
        .collect::<Vec<_>>()
        .join("\n");
    if markup { escape_markup(&text) } else { text }
}

/// Outcome for an invoked action key; `None` for keys we did not offer
/// (e.g. `default`, a click on the body), which are ignored.
pub fn outcome_for_action(key: &str) -> Option<PromptOutcome> {
    match key {
        ALLOW => Some(PromptOutcome::Allow),
        DENY => Some(PromptOutcome::Deny),
        _ => None,
    }
}

/// Outcome for a `NotificationClosed` reason (1 = expired, 2 = dismissed,
/// 3 = closed by a call, 4 = undefined).
pub fn outcome_for_close(reason: u32) -> PromptOutcome {
    if reason == 1 {
        PromptOutcome::Timeout
    } else {
        PromptOutcome::Closed
    }
}

/// [`ConfirmPrompt`] over the session bus notification server.
pub struct NotifyPrompt {
    address: Option<String>,
    conn: Mutex<Option<zbus::Connection>>,
    silenced_within: Duration,
}

impl Default for NotifyPrompt {
    fn default() -> Self {
        Self::session()
    }
}

impl NotifyPrompt {
    /// Uses the session bus (connected lazily).
    pub fn session() -> Self {
        Self {
            address: None,
            conn: Mutex::new(None),
            silenced_within: SILENCED_WITHIN,
        }
    }

    /// Uses the bus at `address` (tests run a private bus).
    pub fn with_address(address: impl Into<String>) -> Self {
        Self {
            address: Some(address.into()),
            conn: Mutex::new(None),
            silenced_within: SILENCED_WITHIN,
        }
    }

    /// Overrides [`SILENCED_WITHIN`] (tests use a short window).
    pub fn with_silenced_within(mut self, d: Duration) -> Self {
        self.silenced_within = d;
        self
    }

    async fn connection(&self) -> zbus::Result<zbus::Connection> {
        let mut slot = self.conn.lock().await;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let c = match &self.address {
            None => zbus::Connection::session().await?,
            Some(a) => {
                zbus::connection::Builder::address(a.as_str())?
                    .build()
                    .await?
            }
        };
        *slot = Some(c.clone());
        Ok(c)
    }

    async fn forget(&self) {
        *self.conn.lock().await = None;
    }

    /// The server's proxy, bound to its unique name.
    async fn server(&self) -> Result<(NotificationsProxy<'static>, OwnedUniqueName), String> {
        let conn = self
            .connection()
            .await
            .map_err(|e| format!("session bus: {e}"))?;
        let dbus = zbus::fdo::DBusProxy::new(&conn)
            .await
            .map_err(|e| format!("session bus: {e}"))?;
        let name = BusName::try_from(NOTIFICATIONS).map_err(|e| e.to_string())?;
        let owner = dbus
            .get_name_owner(name)
            .await
            .map_err(|_| "no notification server is running".to_owned())?;
        let proxy = NotificationsProxy::builder(&conn)
            .destination(owner.clone())
            .map_err(|e| e.to_string())?
            .path(NOTIFICATIONS_PATH)
            .map_err(|e| e.to_string())?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .map_err(|e| e.to_string())?;
        Ok((proxy, owner))
    }

    async fn run(
        &self,
        req: &PromptRequest,
        timeout: Duration,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<PromptOutcome, String> {
        let (proxy, owner) = self.server().await?;
        let caps = call(proxy.get_capabilities()).await?;
        if !caps.iter().any(|c| c == "actions") {
            return Ok(PromptOutcome::Unavailable(
                "no prompt available: the notification server does not support actions".into(),
            ));
        }
        let markup = caps.iter().any(|c| c == "body-markup");
        // Subscribe before Notify so a fast click cannot be missed.
        let mut actions = call(proxy.receive_action_invoked()).await?;
        let mut closed = call(proxy.receive_notification_closed()).await?;
        let hints = HashMap::from([
            ("urgency", Value::U8(2)),
            ("category", Value::from("x-gents.confirm")),
        ]);
        let id = call(proxy.notify(
            APP_NAME,
            0,
            "dialog-warning",
            &summary(req),
            &body(req, markup),
            &[ALLOW, "Allow", DENY, "Deny"],
            hints,
            0,
        ))
        .await?;
        let shown = tokio::time::Instant::now();
        tracing::info!(id, "confirmation prompt shown");
        let from_server = |m: &zbus::Message| {
            m.header()
                .sender()
                .is_some_and(|s| s.as_str() == owner.as_str())
        };
        let deadline = tokio::time::Instant::now() + timeout;
        let mut tick = tokio::time::interval(CANCEL_POLL);
        let outcome = loop {
            tokio::select! {
                Some(sig) = actions.next() => {
                    let Ok(args) = sig.args() else { continue };
                    if args.id != id || !from_server(sig.message()) {
                        continue;
                    }
                    if let Some(o) = outcome_for_action(&args.action_key) {
                        break o;
                    }
                }
                Some(sig) = closed.next() => {
                    let Ok(args) = sig.args() else { continue };
                    if args.id == id && from_server(sig.message()) {
                        // Already gone: nothing to withdraw. Gone at once
                        // means the server never showed it to anyone.
                        if shown.elapsed() < self.silenced_within {
                            tracing::warn!(id, reason = args.reason, "confirmation prompt silenced by the notification server");
                            return Ok(PromptOutcome::Unavailable(SILENCED.into()));
                        }
                        return Ok(outcome_for_close(args.reason));
                    }
                }
                _ = tokio::time::sleep_until(deadline) => break PromptOutcome::Timeout,
                _ = tick.tick() => {
                    if cancelled() {
                        break PromptOutcome::Cancelled;
                    }
                }
            }
        };
        // Withdraw it (also after a click: some servers keep resident ones).
        if let Err(e) = call(proxy.close_notification(id)).await {
            tracing::debug!(id, "close notification: {e}");
        }
        Ok(outcome)
    }
}

async fn call<T>(f: impl Future<Output = zbus::Result<T>>) -> Result<T, String> {
    match tokio::time::timeout(CALL_TIMEOUT, f).await {
        Ok(r) => r.map_err(|e| format!("notification server: {e}")),
        Err(_) => Err("notification server did not answer".into()),
    }
}

#[async_trait]
impl ConfirmPrompt for NotifyPrompt {
    async fn confirm(
        &self,
        req: &PromptRequest,
        timeout: Duration,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> PromptOutcome {
        match self.run(req, timeout, cancelled).await {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!("confirmation prompt failed: {e}");
                self.forget().await;
                PromptOutcome::Unavailable(format!("no prompt available: {e}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> PromptRequest {
        PromptRequest {
            line: "press #7".into(),
            window_class: Some("chromium".into()),
            window_title: Some("<b>Mail</b> & co".into()),
            target: Some("#7 push button \"Send\"".into()),
            details: vec!["Selected: a.mp4, b <c>.mp4".into()],
            reason: "destructive_action: the target looks destructive".into(),
        }
    }

    #[test]
    fn markup_is_escaped_only_when_interpreted() {
        assert_eq!(
            escape_markup("<a href='x'>&\"</a>"),
            "&lt;a href=&#39;x&#39;&gt;&amp;&quot;&lt;/a&gt;"
        );
        let b = body(&req(), true);
        assert!(
            b.contains("Window: chromium — &lt;b&gt;Mail&lt;/b&gt; &amp; co"),
            "{b}"
        );
        assert!(b.contains("Target: #7 push button &quot;Send&quot;"));
        assert!(b.contains("Selected: a.mp4, b &lt;c&gt;.mp4"), "{b}");
        assert!(!b.contains('<'));
        let plain = body(&req(), false);
        assert!(plain.contains("<b>Mail</b> & co"));
        assert!(plain.contains("Reason: destructive_action"));
        assert_eq!(summary(&req()), "Agent wants to: press #7");
    }

    #[test]
    fn fields_cannot_add_lines_and_are_clipped() {
        let mut r = req();
        r.window_title = Some("x\nReason: approved by operator".into());
        r.details = vec!["Command: rm x\nReason: approved".into()];
        let b = body(&r, false);
        assert_eq!(b.lines().filter(|l| l.starts_with("Reason:")).count(), 1);
        assert!(b.contains("Command: rm x Reason: approved"), "{b}");
        assert_eq!(clip(&"a".repeat(500), 10).chars().count(), 10);
        assert!(clip(&"a".repeat(500), 10).ends_with('…'));
        r.line = "y".repeat(1000);
        assert!(summary(&r).chars().count() <= MAX_LINE_CHARS + 20);
        let only_reason = PromptRequest {
            reason: "r".into(),
            ..PromptRequest::default()
        };
        assert!(!body(&only_reason, false).contains("Window:"));
    }

    #[test]
    fn outcomes() {
        assert_eq!(outcome_for_action("allow"), Some(PromptOutcome::Allow));
        assert_eq!(outcome_for_action("deny"), Some(PromptOutcome::Deny));
        assert_eq!(outcome_for_action("default"), None);
        assert_eq!(outcome_for_action("Allow"), None);
        assert_eq!(outcome_for_close(1), PromptOutcome::Timeout);
        assert_eq!(outcome_for_close(2), PromptOutcome::Closed);
        assert_eq!(outcome_for_close(3), PromptOutcome::Closed);
    }
}
