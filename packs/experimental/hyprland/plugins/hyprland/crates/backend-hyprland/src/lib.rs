//! Hyprland backend of `gents-desktop` (design §8): its own IPC client for
//! `.socket.sock` / `.socket2.sock`, Lua dispatch with a classic fallback,
//! and the mapping onto `desktop-core` types.
//!
//! - [`discovery`]: find the live instance without session env vars.
//! - [`ipc`]: request client (`j/` queries, dispatch), timeouts, re-discovery.
//! - [`lua`]: injection-safe Lua literal encoder and dispatch builder.
//! - [`exec`]: argv → `sh -c` command lines for `exec_cmd` (single-quoted, no shell semantics).
//! - [`models`]: typed `j/` replies.
//! - [`events`]: the event stream with reconnect.
//! - [`model`]: `wN` refs, desktop model, binds as chords.
//!
//! Hyprland exposes no session-lock query over IPC (checked on 0.56.2:
//! `hyprctl` has none, and the `locked` field of `j/binds` is a bind flag), so
//! [`Hyprland`] reports the lock state as unknown; the daemon falls back to
//! logind. `hyprland_lock_notifier_v1` comes with the Wayland backend.

pub mod discovery;
pub mod events;
pub mod exec;
pub mod ipc;
pub mod lua;
pub mod model;
pub mod models;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use desktop_backend::{
    BackendError, Compositor, Desktop, FocusStep, WINDOW_EVENT_CAPACITY, WindowEvent, check,
};
use desktop_core::grammar::Chord;
use desktop_core::protocol::{CheckStatus, DoctorCheck};
use desktop_core::{AgentWorkspace, DesktopPoint, WindowRef};

pub use events::{Event, EventStream};
pub use ipc::{HyprClient, IpcError, Locator};
pub use lua::{Address, Dispatch, Syntax, lua_str};
pub use model::RefMap;

impl From<IpcError> for BackendError {
    fn from(e: IpcError) -> Self {
        match e {
            e if e.is_unavailable() => Self::Unavailable(e.to_string()),
            IpcError::Encode(e) => Self::Invalid(e.to_string()),
            e => Self::Compositor(e.to_string()),
        }
    }
}

/// Colour of the pilot "driving" notification and window border.
pub const DRIVING_COLOR: &str = "rgb(ff0000)";
/// Colour of the "gents is recording" notification (orange).
pub const RECORDING_COLOR: &str = "rgb(ff8800)";
/// Colour of the short "stopped driving" notification.
pub const ENDED_COLOR: &str = "rgb(33ccff)";
/// Lifetime of the "stopped driving" notification.
pub const ENDED_TIMEOUT_MS: u32 = 4_000;
/// Window property used for the pilot border (`unset` restores it).
pub const BORDER_PROP: &str = "active_border_color";

/// The Hyprland [`Compositor`].
#[derive(Debug)]
pub struct Hyprland {
    client: HyprClient,
    refs: Mutex<RefMap>,
    events: tokio::sync::broadcast::Sender<WindowEvent>,
    launch_prefix: Vec<&'static str>,
    /// The agent workspace `doctor` reports on.
    agent: AgentWorkspace,
}

/// Converts a socket2 event into a backend-neutral [`WindowEvent`].
pub fn window_event(e: &Event) -> Option<WindowEvent> {
    Some(match e {
        Event::OpenWindow {
            address,
            workspace,
            class,
            title,
        } => WindowEvent::Opened {
            address: address.to_string(),
            workspace: workspace.clone(),
            class: class.clone(),
            title: title.clone(),
        },
        Event::CloseWindow { address } => WindowEvent::Closed {
            address: address.to_string(),
        },
        Event::MoveWindow {
            address, workspace, ..
        } => WindowEvent::Moved {
            address: address.to_string(),
            workspace: workspace.clone(),
        },
        Event::WindowTitle { address, title } => WindowEvent::Title {
            address: address.to_string(),
            title: title.clone(),
        },
        _ => return None,
    })
}

impl Hyprland {
    /// A backend over `client`. Launches go through `uwsm-app --` when
    /// `uwsm-app` is on `PATH` (UWSM sessions put apps in their own units).
    pub fn new(client: HyprClient) -> Self {
        let uwsm = exec::on_path("uwsm-app", std::env::var("PATH").ok().as_deref());
        Self {
            client,
            refs: Mutex::new(RefMap::new()),
            events: tokio::sync::broadcast::channel(WINDOW_EVENT_CAPACITY).0,
            launch_prefix: if uwsm {
                vec!["uwsm-app", "--"]
            } else {
                Vec::new()
            },
            agent: AgentWorkspace::default(),
        }
    }

    /// Sets the agent workspace `doctor` reports on (default: `gents`).
    pub fn with_agent_workspace(mut self, agent: AgentWorkspace) -> Self {
        self.agent = agent;
        self
    }

    /// Overrides the launch prefix (e.g. `[]` or `["uwsm-app", "--"]`).
    pub fn with_launch_prefix(mut self, prefix: Vec<&'static str>) -> Self {
        self.launch_prefix = prefix;
        self
    }

    /// The prefix put before every launched argv.
    pub fn launch_prefix(&self) -> &[&'static str] {
        &self.launch_prefix
    }

    /// Feeds one socket2 event to [`Compositor::window_events`] subscribers.
    /// The daemon's event follower calls this for every event.
    pub fn publish(&self, e: &Event) {
        if let Some(w) = window_event(e) {
            // No subscribers is fine.
            let _ = self.events.send(w);
        }
    }

    fn address(s: &str) -> Result<Address, BackendError> {
        s.parse()
            .map_err(|e: lua::LuaError| BackendError::Invalid(e.to_string()))
    }

    /// A backend for the current user's runtime dir.
    pub fn from_env() -> Self {
        Self::new(HyprClient::new(Arc::new(Locator::from_env())))
    }

    /// The IPC client.
    pub fn client(&self) -> &HyprClient {
        &self.client
    }

    /// The address behind a `wN` ref, if it was ever listed.
    pub fn address_of(&self, r: WindowRef) -> Option<Address> {
        let refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        refs.address(r).and_then(|a| a.parse().ok())
    }

    /// Issues a dispatch (Lua or classic, as detected).
    pub async fn dispatch(&self, d: &Dispatch) -> Result<(), BackendError> {
        Ok(self.client.dispatch(d).await?)
    }

    async fn check_dispatch(&self) -> DoctorCheck {
        let name = "hyprland_dispatch";
        match self.client.syntax().await {
            Err(e) => check(name, CheckStatus::Fail, e.to_string()),
            Ok(Syntax::Classic) => check(
                name,
                CheckStatus::Warn,
                "config is not Lua: using the classic dispatch fallback (Hyprland 0.56+ with a Lua config is the tested path)",
            ),
            // The only dispatch doctor ever issues: a no-op.
            Ok(Syntax::Lua) => match self.client.dispatch(&Dispatch::NoOp).await {
                Ok(()) => check(
                    name,
                    CheckStatus::Ok,
                    "Lua dispatch available (hl.dsp.no_op accepted)",
                ),
                Err(e) => check(
                    name,
                    CheckStatus::Fail,
                    format!("Lua config detected but dispatch failed: {e}"),
                ),
            },
        }
    }
}

#[async_trait]
impl Compositor for Hyprland {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    async fn version(&self) -> Result<String, BackendError> {
        Ok(self.client.version().await?.display().to_owned())
    }

    async fn desktop(&self) -> Result<Desktop, BackendError> {
        let c = &self.client;
        let (clients, workspaces, monitors, active) =
            tokio::try_join!(c.clients(), c.workspaces(), c.monitors(), c.active_window())?;
        let raw = model::RawState {
            clients,
            workspaces,
            monitors,
            active_window: active.map(|a| a.address),
        };
        let mut refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        Ok(model::build_desktop(&mut refs, &raw))
    }

    async fn binds(&self) -> Result<Vec<Chord>, BackendError> {
        Ok(model::bind_chords(&self.client.binds().await?).0)
    }

    fn window_events(&self) -> Option<tokio::sync::broadcast::Receiver<WindowEvent>> {
        Some(self.events.subscribe())
    }

    async fn launch(&self, argv: &[String], workspace: &str) -> Result<(), BackendError> {
        let cmd = exec::command_line(&self.launch_prefix, argv)
            .map_err(|e| BackendError::Invalid(e.to_string()))?;
        self.dispatch(&Dispatch::ExecCmd {
            cmd,
            workspace: Some(format!("{workspace} silent")),
        })
        .await
    }

    async fn move_window(&self, address: &str, workspace: &str) -> Result<(), BackendError> {
        self.dispatch(&Dispatch::MoveWindow {
            window: Self::address(address)?,
            workspace: workspace.to_owned(),
            follow: false,
        })
        .await
    }

    async fn close_window(&self, address: &str) -> Result<(), BackendError> {
        self.dispatch(&Dispatch::CloseWindow {
            window: Self::address(address)?,
        })
        .await
    }

    async fn toggle_special(&self, name: &str) -> Result<(), BackendError> {
        self.dispatch(&Dispatch::ToggleSpecial {
            name: name.to_owned(),
        })
        .await
    }

    async fn cursor_pos(&self) -> Result<DesktopPoint, BackendError> {
        let p = self.client.cursor_pos().await?;
        Ok(DesktopPoint { x: p.x, y: p.y })
    }

    /// One atomic Lua function for several steps (`dispatch function() … end`).
    async fn focus(&self, steps: &[FocusStep]) -> Result<(), BackendError> {
        let mut ds = steps
            .iter()
            .map(|s| {
                Ok(match s {
                    FocusStep::ToggleSpecial(name) => {
                        Dispatch::ToggleSpecial { name: name.clone() }
                    }
                    FocusStep::Window(a) => Dispatch::Focus {
                        window: Self::address(a)?,
                    },
                    FocusStep::Workspace(w) => Dispatch::FocusWorkspace {
                        workspace: w.clone(),
                    },
                })
            })
            .collect::<Result<Vec<_>, BackendError>>()?;
        match ds.len() {
            0 => Ok(()),
            1 => self.dispatch(&ds.remove(0)).await,
            _ => self.dispatch(&Dispatch::Atomic(ds)).await,
        }
    }

    async fn show_driving(&self, text: &str, timeout: Duration) -> Result<(), BackendError> {
        self.dispatch(&Dispatch::Notify {
            text: text.to_owned(),
            timeout_ms: u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX),
            color: DRIVING_COLOR.to_owned(),
        })
        .await
    }

    /// Dismisses first, then shows the short note; both are tried, the
    /// first error is returned.
    async fn end_driving(&self, text: &str, ended: &str) -> Result<(), BackendError> {
        let dismissed = self
            .dispatch(&Dispatch::DismissNotifications {
                text: text.to_owned(),
            })
            .await;
        let shown = self
            .dispatch(&Dispatch::Notify {
                text: ended.to_owned(),
                timeout_ms: ENDED_TIMEOUT_MS,
                color: ENDED_COLOR.to_owned(),
            })
            .await;
        dismissed.and(shown)
    }

    async fn show_recording(&self, text: &str, timeout: Duration) -> Result<(), BackendError> {
        self.dispatch(&Dispatch::Notify {
            text: text.to_owned(),
            timeout_ms: u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX),
            color: RECORDING_COLOR.to_owned(),
        })
        .await
    }

    /// Same dispatches as [`Compositor::end_driving`].
    async fn end_recording(&self, text: &str, ended: &str) -> Result<(), BackendError> {
        self.end_driving(text, ended).await
    }

    async fn mark_window(&self, address: &str, on: bool) -> Result<(), BackendError> {
        self.dispatch(&Dispatch::SetProp {
            window: Self::address(address)?,
            prop: BORDER_PROP.to_owned(),
            value: if on { DRIVING_COLOR } else { "unset" }.to_owned(),
        })
        .await
    }

    async fn doctor(&self) -> Vec<DoctorCheck> {
        let inst = self.client.locator().instance().await;
        let version = self.client.version().await;
        let reach = match (&inst, &version) {
            (Ok(i), Ok(v)) => check(
                "hyprland",
                CheckStatus::Ok,
                format!("Hyprland {} (instance {})", v.display(), i.signature),
            ),
            (Err(e), _) => check(
                "hyprland",
                CheckStatus::Fail,
                format!("{e}; is Hyprland running in this user's session?"),
            ),
            (_, Err(e)) => check("hyprland", CheckStatus::Fail, e.to_string()),
        };
        if reach.status == CheckStatus::Fail {
            return vec![reach];
        }
        let mut checks = vec![reach, self.check_dispatch().await];
        checks.push(match self.client.binds().await {
            Ok(b) => {
                let (chords, skipped) = model::bind_chords(&b);
                check(
                    "compositor_binds",
                    CheckStatus::Ok,
                    format!("{} key chords reserved by Hyprland binds ({skipped} mouse/switch/keycode binds ignored)", chords.len()),
                )
            }
            Err(e) => check("compositor_binds", CheckStatus::Warn, format!("cannot read binds: {e}")),
        });
        let agent = &self.agent;
        let kind = if agent.is_special() {
            "hidden special workspace"
        } else {
            "visible workspace"
        };
        checks.push(match self.client.workspaces().await {
            Ok(ws) => match ws.iter().find(|w| agent.is(&w.name)) {
                Some(w) => check(
                    "agent_workspace",
                    CheckStatus::Ok,
                    format!(
                        "{agent} ({kind}, dispatch {}) exists with {} window(s)",
                        agent.dispatch(),
                        w.windows
                    ),
                ),
                None => check(
                    "agent_workspace",
                    CheckStatus::Ok,
                    format!(
                        "{agent} ({kind}, dispatch {}) is created on first launch",
                        agent.dispatch()
                    ),
                ),
            },
            Err(e) => check("agent_workspace", CheckStatus::Warn, e.to_string()),
        });
        checks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_fixture() -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/status.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn actions_are_lua_dispatches_that_never_follow() {
        let status = status_fixture();
        let (rt, log) = crate::ipc::tests::fake_hypr(move |req| match req {
            "j/status" => status.clone(),
            _ => "ok".into(),
        });
        let h = Hyprland::new(HyprClient::new(Arc::new(Locator::new(rt.path().into()))))
            .with_launch_prefix(vec!["uwsm-app", "--"]);
        let agent = AgentWorkspace::default();
        h.launch(&["pinta".into(), "it's \"x\"".into()], &agent.dispatch())
            .await
            .unwrap();
        h.move_window("0xabc", &agent.dispatch()).await.unwrap();
        h.close_window("0xabc").await.unwrap();
        h.toggle_special("gents").await.unwrap();
        let special: AgentWorkspace = "special:gents".parse().unwrap();
        h.launch(&["papers".into()], &special.dispatch())
            .await
            .unwrap();
        h.move_window("0xabc", &special.dispatch()).await.unwrap();
        h.launch(
            &["papers".into()],
            &"9".parse::<AgentWorkspace>().unwrap().dispatch(),
        )
        .await
        .unwrap();
        for bad in ["abc", "0xabc\")", ""] {
            assert!(matches!(
                h.move_window(bad, "1").await,
                Err(BackendError::Invalid(_))
            ));
            assert!(matches!(
                h.close_window(bad).await,
                Err(BackendError::Invalid(_))
            ));
        }
        assert!(matches!(
            h.launch(&[], &agent.dispatch()).await,
            Err(BackendError::Invalid(_))
        ));
        let log = log.lock().unwrap();
        let dispatches: Vec<&str> = log
            .iter()
            .map(String::as_str)
            .filter(|r| r.starts_with("dispatch"))
            .collect();
        assert_eq!(
            dispatches,
            [
                r#"dispatch hl.dsp.exec_cmd("exec 'uwsm-app' '--' 'pinta' 'it'\\''s \"x\"'", { workspace = "name:gents silent" })"#,
                r#"dispatch hl.dsp.window.move({ workspace = "name:gents", window = "address:0xabc", follow = false })"#,
                r#"dispatch hl.dsp.window.close({ window = "address:0xabc" })"#,
                r#"dispatch hl.dsp.workspace.toggle_special("gents")"#,
                r#"dispatch hl.dsp.exec_cmd("exec 'uwsm-app' '--' 'papers'", { workspace = "special:gents silent" })"#,
                r#"dispatch hl.dsp.window.move({ workspace = "special:gents", window = "address:0xabc", follow = false })"#,
                r#"dispatch hl.dsp.exec_cmd("exec 'uwsm-app' '--' 'papers'", { workspace = "9 silent" })"#,
            ]
        );
    }

    #[tokio::test]
    async fn pilot_focus_indicator_and_cursor() {
        let status = status_fixture();
        let (rt, log) = crate::ipc::tests::fake_hypr(move |req| match req {
            "j/status" => status.clone(),
            "j/cursorpos" => r#"{"x": 555, "y": 696}"#.into(),
            _ => "ok".into(),
        });
        let h = Hyprland::new(HyprClient::new(Arc::new(Locator::new(rt.path().into()))));
        assert_eq!(
            h.cursor_pos().await.unwrap(),
            DesktopPoint { x: 555.0, y: 696.0 }
        );
        h.focus(&[]).await.unwrap();
        h.focus(&[
            FocusStep::ToggleSpecial("gents".into()),
            FocusStep::Window("0xabc".into()),
        ])
        .await
        .unwrap();
        h.focus(&[FocusStep::Workspace("4".into())]).await.unwrap();
        // Follow view: switch to the named agent workspace, go back.
        h.focus(&[FocusStep::Workspace("name:gents".into())])
            .await
            .unwrap();
        h.focus(&[FocusStep::Workspace("previous".into())])
            .await
            .unwrap();
        // Injection attempts stay one Lua string literal.
        h.focus(&[FocusStep::Workspace(
            "name:x\" }) hl.dsp.exec_cmd(\"rm".into(),
        )])
        .await
        .unwrap();
        h.show_driving("driving", Duration::from_secs(2))
            .await
            .unwrap();
        h.end_driving("driving", "stopped").await.unwrap();
        h.mark_window("0xabc", true).await.unwrap();
        h.mark_window("0xabc", false).await.unwrap();
        h.show_recording("rec \"w3\"", Duration::from_secs(70))
            .await
            .unwrap();
        h.end_recording("rec \"w3\"", "saved").await.unwrap();
        assert!(matches!(
            h.focus(&[FocusStep::Window("0xabc\")".into())]).await,
            Err(BackendError::Invalid(_))
        ));
        let log = log.lock().unwrap();
        let dispatches: Vec<&str> = log
            .iter()
            .map(String::as_str)
            .filter(|r| r.starts_with("dispatch"))
            .collect();
        assert_eq!(
            dispatches,
            [
                r#"dispatch function() hl.dispatch(hl.dsp.workspace.toggle_special("gents")) hl.dispatch(hl.dsp.focus({ window = "address:0xabc" })) end"#,
                r#"dispatch hl.dsp.focus({ workspace = "4" })"#,
                r#"dispatch hl.dsp.focus({ workspace = "name:gents" })"#,
                r#"dispatch hl.dsp.focus({ workspace = "previous" })"#,
                r#"dispatch hl.dsp.focus({ workspace = "name:x\" }) hl.dsp.exec_cmd(\"rm" })"#,
                r#"dispatch function() hl.notification.create({ text = "driving", timeout = 2000, color = "rgb(ff0000)" }) end"#,
                r#"dispatch function() for _, n in ipairs(hl.notification.get()) do if n:get_text() == "driving" then n:dismiss() end end end"#,
                r#"dispatch function() hl.notification.create({ text = "stopped", timeout = 4000, color = "rgb(33ccff)" }) end"#,
                r#"dispatch hl.dsp.window.set_prop({ prop = "active_border_color", value = "rgb(ff0000)", window = "address:0xabc" })"#,
                r#"dispatch hl.dsp.window.set_prop({ prop = "active_border_color", value = "unset", window = "address:0xabc" })"#,
                r#"dispatch function() hl.notification.create({ text = "rec \"w3\"", timeout = 70000, color = "rgb(ff8800)" }) end"#,
                r#"dispatch function() for _, n in ipairs(hl.notification.get()) do if n:get_text() == "rec \"w3\"" then n:dismiss() end end end"#,
                r#"dispatch function() hl.notification.create({ text = "saved", timeout = 4000, color = "rgb(33ccff)" }) end"#,
            ]
        );
    }

    #[test]
    fn socket2_events_become_window_events() {
        let h = Hyprland::new(HyprClient::new(Arc::new(Locator::new(
            "/nonexistent".into(),
        ))));
        let mut rx = h.window_events().unwrap();
        h.publish(&Event::parse(
            "openwindow>>abc1,special:gents,org.gnome.Papers,Doc, 1",
        ));
        h.publish(&Event::parse("workspacev2>>4,4"));
        h.publish(&Event::parse("windowtitlev2>>abc1,New"));
        h.publish(&Event::parse("movewindowv2>>abc1,3,3"));
        h.publish(&Event::parse("closewindow>>abc1"));
        let got: Vec<WindowEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(
            got,
            [
                WindowEvent::Opened {
                    address: "0xabc1".into(),
                    workspace: "special:gents".into(),
                    class: "org.gnome.Papers".into(),
                    title: "Doc, 1".into()
                },
                WindowEvent::Title {
                    address: "0xabc1".into(),
                    title: "New".into()
                },
                WindowEvent::Moved {
                    address: "0xabc1".into(),
                    workspace: "3".into()
                },
                WindowEvent::Closed {
                    address: "0xabc1".into()
                },
            ]
        );
    }
}
