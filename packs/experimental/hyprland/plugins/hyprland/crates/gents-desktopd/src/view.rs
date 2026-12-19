//! The agent workspace and **follow view** (design "Changes from §0").
//!
//! The agent workspace is a normal, visible named workspace (`gents`) by
//! default; `GENTS_DESKTOP_AGENT_WORKSPACE` picks another name, a number, or
//! `special:<name>` for the old hidden workspace. With follow on (the
//! default; `GENTS_DESKTOP_FOLLOW=0` turns it off) an `act` batch that works
//! on the agent workspace first switches the operator's view there and leaves
//! it there: the operator watches. `hide agent` goes back to the workspace
//! the operator was on before the daemon last switched them (Hyprland's
//! `previous` when none was recorded).

use std::sync::Mutex;

use desktop_backend::{BackendError, Compositor, Desktop, FocusStep};
use desktop_core::AgentWorkspace;
use desktop_core::protocol::{View as ViewChoice, WindowInfo};
use desktop_core::workspace::selector_for;

/// Environment variable naming the agent workspace.
pub const ENV_AGENT_WORKSPACE: &str = "GENTS_DESKTOP_AGENT_WORKSPACE";
/// Environment variable turning follow view off (`0`).
pub const ENV_FOLLOW: &str = "GENTS_DESKTOP_FOLLOW";

/// The agent workspace, the follow switch and where the operator came from.
#[derive(Debug)]
pub struct View {
    agent: AgentWorkspace,
    follow: bool,
    /// The workspace (`j/` name) the operator saw before the daemon last
    /// switched them to the agent workspace.
    came_from: Mutex<Option<String>>,
}

impl Default for View {
    /// `gents`, follow on.
    fn default() -> Self {
        Self::new(AgentWorkspace::default(), true)
    }
}

/// Parses a follow setting: unset or empty is on.
fn parse_follow(v: Option<&str>) -> Result<bool, String> {
    match v.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("" | "1" | "true" | "yes" | "on") => Ok(true),
        Some("0" | "false" | "no" | "off") => Ok(false),
        Some(other) => Err(format!(
            "invalid {ENV_FOLLOW}={other:?}: use 1 (follow the agent, the default) or 0"
        )),
    }
}

impl View {
    /// A view setting.
    pub fn new(agent: AgentWorkspace, follow: bool) -> Self {
        Self {
            agent,
            follow,
            came_from: Mutex::new(None),
        }
    }

    /// Reads [`ENV_AGENT_WORKSPACE`] and [`ENV_FOLLOW`] through `get`.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let agent = match get(ENV_AGENT_WORKSPACE) {
            Some(v) => v
                .parse::<AgentWorkspace>()
                .map_err(|e| format!("{ENV_AGENT_WORKSPACE}: {e}"))?,
            None => AgentWorkspace::default(),
        };
        Ok(Self::new(agent, parse_follow(get(ENV_FOLLOW).as_deref())?))
    }

    /// The agent workspace.
    pub fn agent(&self) -> &AgentWorkspace {
        &self.agent
    }

    /// Whether the operator's view follows the agent by default.
    pub fn follow(&self) -> bool {
        self.follow
    }

    /// Whether this call follows: the per-call choice wins, else the
    /// daemon default.
    pub fn follows(&self, choice: Option<ViewChoice>) -> bool {
        match choice {
            Some(ViewChoice::Follow) => true,
            Some(ViewChoice::Background) => false,
            None => self.follow,
        }
    }

    /// The workspace recorded by the last switch, if any.
    pub fn came_from(&self) -> Option<String> {
        self.came_from
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_came_from(&self, ws: Option<String>) {
        *self.came_from.lock().unwrap_or_else(|e| e.into_inner()) = ws;
    }

    /// Whether the operator sees the agent workspace: a special one shown
    /// on the focused monitor, a named/numbered one active on its monitor.
    pub fn agent_shown(&self, d: &Desktop) -> bool {
        let focused = d
            .monitors
            .iter()
            .find(|m| m.focused)
            .map(|m| m.name.as_str());
        d.workspaces.iter().any(|w| {
            self.agent.is(&w.name)
                && w.visible
                && (!self.agent.is_special() || focused.is_none_or(|f| f == w.monitor))
        })
    }

    /// Switches the operator's view to the agent workspace (a special one is
    /// toggled on) and records the workspace they were on.
    pub async fn show(&self, c: &dyn Compositor, d: &Desktop) -> Result<(), BackendError> {
        if let Some(name) = self.agent.special_name() {
            return c.toggle_special(name).await;
        }
        let from = d
            .monitors
            .iter()
            .find(|m| m.focused)
            .map(|m| m.active_workspace.clone())
            .filter(|w| !w.is_empty() && !self.agent.is(w));
        c.focus(&[FocusStep::Workspace(self.agent.dispatch())])
            .await?;
        if from.is_some() {
            self.set_came_from(from);
        }
        Ok(())
    }

    /// Leaves the agent workspace: hides a special one, otherwise returns to
    /// the recorded workspace (else Hyprland's `previous`). Returns where to.
    pub async fn hide(&self, c: &dyn Compositor) -> Result<String, BackendError> {
        if let Some(name) = self.agent.special_name() {
            c.toggle_special(name).await?;
            return Ok("the workspace below it".to_owned());
        }
        let back = self.came_from().filter(|w| !self.agent.is(w));
        let (selector, label) = match &back {
            Some(w) => (selector_for(w), format!("workspace {w}")),
            None => (
                "previous".to_owned(),
                "the previous workspace (none recorded)".to_owned(),
            ),
        };
        c.focus(&[FocusStep::Workspace(selector)]).await?;
        self.set_came_from(None);
        Ok(label)
    }
}

/// Whether window `w` is what the operator sees: its workspace is visible
/// and no special workspace covers it on its monitor. Focusing a window in
/// view never changes the visible workspace.
pub fn in_view(d: &Desktop, w: &WindowInfo) -> bool {
    let visible = |name: &str| d.workspaces.iter().any(|x| x.name == name && x.visible);
    if !visible(&w.workspace) {
        return false;
    }
    w.workspace.starts_with("special:")
        || !d
            .workspaces
            .iter()
            .any(|x| x.visible && x.name.starts_with("special:") && x.monitor == w.monitor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::protocol::{MonitorInfo, WorkspaceInfo};
    use desktop_core::{Rect, WindowRef};

    fn ws(name: &str, visible: bool) -> WorkspaceInfo {
        WorkspaceInfo {
            name: name.into(),
            monitor: "eDP-1".into(),
            windows: 1,
            visible,
        }
    }

    fn win(n: u32, ws: &str) -> WindowInfo {
        WindowInfo {
            id: WindowRef::new(n).unwrap(),
            address: format!("0x{n}"),
            pid: n,
            class: "c".into(),
            title: "t".into(),
            workspace: ws.into(),
            monitor: "eDP-1".into(),
            geometry: Rect::default(),
            focused: false,
            a11y: true,
            toplevel_id: None,
            focus_rank: None,
        }
    }

    fn desktop(active: &str, workspaces: Vec<WorkspaceInfo>) -> Desktop {
        Desktop {
            monitors: vec![MonitorInfo {
                name: "eDP-1".into(),
                geometry: Rect::new(0, 0, 1600, 1000),
                scale: 1.0,
                focused: true,
                active_workspace: active.into(),
            }],
            workspaces,
            windows: vec![],
        }
    }

    #[test]
    fn env_defaults_and_overrides() {
        let v = View::from_env(|_| None).unwrap();
        assert_eq!(v.agent().dispatch(), "name:gents");
        assert!(v.follow());
        let env = |a: &'static str, f: &'static str| {
            move |k: &str| match k {
                ENV_AGENT_WORKSPACE => Some(a.to_owned()),
                ENV_FOLLOW => Some(f.to_owned()),
                _ => None,
            }
        };
        let v = View::from_env(env("special:gents", "0")).unwrap();
        assert!(v.agent().is_special() && !v.follow());
        let v = View::from_env(env("9", "off")).unwrap();
        assert_eq!((v.agent().dispatch(), v.follow()), ("9".to_owned(), false));
        let v = View::from_env(env("", "")).unwrap();
        assert_eq!(
            (v.agent().json_name(), v.follow()),
            ("gents".to_owned(), true)
        );
        assert!(
            View::from_env(env("a,b", "1"))
                .unwrap_err()
                .contains(ENV_AGENT_WORKSPACE)
        );
        assert!(
            View::from_env(env("gents", "maybe"))
                .unwrap_err()
                .contains(ENV_FOLLOW)
        );
    }

    #[test]
    fn per_call_choice_overrides_the_default() {
        let on = View::default();
        let off = View::new(AgentWorkspace::default(), false);
        assert!(on.follows(None) && !off.follows(None));
        assert!(on.follows(Some(ViewChoice::Follow)) && off.follows(Some(ViewChoice::Follow)));
        assert!(!on.follows(Some(ViewChoice::Background)));
        assert!(!off.follows(Some(ViewChoice::Background)));
    }

    #[test]
    fn agent_shown_named_and_special() {
        let named = View::default();
        assert!(!named.agent_shown(&desktop("4", vec![ws("4", true), ws("gents", false)])));
        assert!(named.agent_shown(&desktop("gents", vec![ws("4", false), ws("gents", true)])));
        // A special workspace with the same name is not the named one.
        assert!(!named.agent_shown(&desktop(
            "4",
            vec![ws("4", true), ws("special:gents", true)]
        )));
        let special = View::new("special:gents".parse().unwrap(), true);
        assert!(special.agent_shown(&desktop(
            "4",
            vec![ws("4", true), ws("special:gents", true)]
        )));
        assert!(!special.agent_shown(&desktop(
            "4",
            vec![ws("4", true), ws("special:gents", false)]
        )));
    }

    #[test]
    fn in_view_respects_shown_specials() {
        let d = desktop("4", vec![ws("4", true), ws("gents", false)]);
        assert!(in_view(&d, &win(1, "4")));
        assert!(!in_view(&d, &win(2, "gents")));
        let d = desktop("4", vec![ws("4", true), ws("special:gents", true)]);
        assert!(
            !in_view(&d, &win(1, "4")),
            "covered by the special workspace"
        );
        assert!(in_view(&d, &win(2, "special:gents")));
    }
}
