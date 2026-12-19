//! Backend seams of `gents-desktop` (design §8).
//!
//! The daemon only talks to these traits, so later compositors (sway, niri,
//! KDE, GNOME) and the capture/accessibility crates plug in without touching
//! the HTTP layer. Values crossing the seam reuse `desktop-core` protocol types.

use std::time::Duration;

use async_trait::async_trait;
use desktop_core::grammar::{Button, Chord, ScrollDir};
use desktop_core::protocol::{
    CheckStatus, DoctorCheck, Element, ElementRef, MonitorInfo, WindowInfo, WorkspaceInfo,
};
use desktop_core::snapshot::ElementIdentity;
use desktop_core::{DesktopPoint, Rect};
use thiserror::Error;
use tokio::sync::broadcast;

/// Why a backend call failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BackendError {
    /// The compositor cannot be reached (not running, socket gone, timeout).
    #[error("compositor unavailable: {0}")]
    Unavailable(String),
    /// The compositor answered with an error or an unparsable reply.
    #[error("compositor error: {0}")]
    Compositor(String),
    /// The caller passed a value the backend refuses (e.g. a bad address).
    #[error("invalid input: {0}")]
    Invalid(String),
    /// The operation is not supported by this backend or configuration. For
    /// element actions this means the element lacks the interface, so only
    /// pilot input can do it (`failed: needs_pilot`).
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A window, element handle or other referenced object no longer exists.
    #[error("not found: {0}")]
    NotFound(String),
    /// Pilot keyboard: the current layout cannot produce this text or key
    /// (the message lists the characters; it is never logged).
    #[error("{0}")]
    Unreachable(String),
}

/// A compositor window event (followed by `launch` to catch windows that
/// ignore the workspace rule, e.g. single-instance apps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowEvent {
    /// A window was mapped.
    Opened {
        /// Compositor address (`0x…`).
        address: String,
        /// Workspace name as `j/clients` reports it, e.g. `gents`.
        workspace: String,
        /// Class / app id.
        class: String,
        /// Title.
        title: String,
    },
    /// A window was closed.
    Closed {
        /// Compositor address.
        address: String,
    },
    /// A window moved to another workspace.
    Moved {
        /// Compositor address.
        address: String,
        /// New workspace name.
        workspace: String,
    },
    /// A window changed its title.
    Title {
        /// Compositor address.
        address: String,
        /// New title.
        title: String,
    },
}

/// Capacity of a backend's [`WindowEvent`] broadcast channel.
pub const WINDOW_EVENT_CAPACITY: usize = 256;

fn unsupported<T>(what: &str) -> Result<T, BackendError> {
    Err(BackendError::Unavailable(format!(
        "{what} is not available with this backend"
    )))
}

/// Monitors, workspaces and windows at one instant.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Desktop {
    /// Monitors.
    pub monitors: Vec<MonitorInfo>,
    /// Workspaces, including special ones.
    pub workspaces: Vec<WorkspaceInfo>,
    /// Mapped toplevel windows with daemon-lifetime `wN` refs.
    pub windows: Vec<WindowInfo>,
}

impl Desktop {
    /// Keeps only windows on `workspace` (monitors and workspaces are kept).
    pub fn filter_workspace(&mut self, workspace: &str) {
        self.windows.retain(|w| w.workspace == workspace);
    }
}

/// A window-management backend (Hyprland in v1).
#[async_trait]
pub trait Compositor: Send + Sync + 'static {
    /// Stable backend name, e.g. `hyprland`.
    fn name(&self) -> &'static str;

    /// Compositor version string.
    async fn version(&self) -> Result<String, BackendError>;

    /// Current monitors, workspaces and windows.
    async fn desktop(&self) -> Result<Desktop, BackendError>;

    /// Key chords bound by the compositor (for the compositor-bind deny rule).
    async fn binds(&self) -> Result<Vec<Chord>, BackendError>;

    /// Session lock state when the compositor knows it; `None` when unknown.
    async fn locked(&self) -> Option<bool> {
        None
    }

    /// Backend-specific doctor checks.
    async fn doctor(&self) -> Vec<DoctorCheck>;

    /// Subscribes to window events; `None` when the backend has no event stream.
    fn window_events(&self) -> Option<broadcast::Receiver<WindowEvent>> {
        None
    }

    /// Starts `argv` from the compositor so its windows open on `workspace`
    /// without switching the operator's view or focus. Each element is one
    /// argument: implementations must never let the compositor's shell split
    /// or interpret it.
    async fn launch(&self, argv: &[String], workspace: &str) -> Result<(), BackendError> {
        let _ = (argv, workspace);
        unsupported("launch")
    }

    /// Moves a window to `workspace`; the view never follows.
    async fn move_window(&self, address: &str, workspace: &str) -> Result<(), BackendError> {
        let _ = (address, workspace);
        unsupported("moving windows")
    }

    /// Asks a window to close (like its close button; the app may refuse).
    async fn close_window(&self, address: &str) -> Result<(), BackendError> {
        let _ = address;
        unsupported("closing windows")
    }

    /// Shows or hides the special workspace `name` (without `special:`) on
    /// the focused monitor.
    async fn toggle_special(&self, name: &str) -> Result<(), BackendError> {
        let _ = name;
        unsupported("toggling the special workspace")
    }

    /// Pointer position in desktop (layout) pixels, read from the compositor
    /// (pilot takeover detection).
    async fn cursor_pos(&self) -> Result<DesktopPoint, BackendError> {
        unsupported("reading the cursor position")
    }

    /// Applies focus steps atomically (pilot "borrow focus" and its restore).
    async fn focus(&self, steps: &[FocusStep]) -> Result<(), BackendError> {
        let _ = steps;
        unsupported("changing focus")
    }

    /// Shows the persistent "agent is driving" notice for at most `timeout`.
    async fn show_driving(&self, text: &str, timeout: Duration) -> Result<(), BackendError> {
        let _ = (text, timeout);
        unsupported("the driving indicator")
    }

    /// Dismisses the notice shown with exactly `text` and briefly shows `ended`.
    async fn end_driving(&self, text: &str, ended: &str) -> Result<(), BackendError> {
        let _ = (text, ended);
        unsupported("the driving indicator")
    }

    /// Shows the persistent "gents is recording" notice for at most `timeout`
    /// (a different colour from the driving notice).
    async fn show_recording(&self, text: &str, timeout: Duration) -> Result<(), BackendError> {
        let _ = (text, timeout);
        unsupported("the recording indicator")
    }

    /// Dismisses the recording notice shown with exactly `text` and briefly
    /// shows `ended`.
    async fn end_recording(&self, text: &str, ended: &str) -> Result<(), BackendError> {
        let _ = (text, ended);
        unsupported("the recording indicator")
    }

    /// Marks (or unmarks) the border of window `address` while it is driven.
    async fn mark_window(&self, address: &str, on: bool) -> Result<(), BackendError> {
        let _ = (address, on);
        unsupported("window marks")
    }
}

/// One step of an atomic focus change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusStep {
    /// Show or hide special workspace `name` (without `special:`) on the focused monitor.
    ToggleSpecial(String),
    /// Focus a window by compositor address.
    Window(String),
    /// Show a workspace by dispatch selector (`4`, `name:gents`, `previous`);
    /// the follow-view switch and the restore of the operator's view.
    Workspace(String),
}

// ------------------------------------------------------------------ pilot input

/// One key press of pilot input: a keycode plus the modifiers and layout
/// group that are active while it is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    /// evdev keycode.
    pub keycode: u32,
    /// Depressed xkb real-modifier mask.
    pub mods: u32,
    /// Locked layout group.
    pub group: u32,
}

/// Opens virtual-input sessions (one per pilot lease).
#[async_trait]
pub trait PilotInput: Send + Sync + 'static {
    /// Connects to the seat and reads its keymap; creates no device and
    /// sends no input. Dropping the session releases and destroys everything.
    async fn open(&self) -> Result<Box<dyn InputSession>, BackendError>;
}

/// Virtual pointer and keyboard of one pilot lease. Devices are created on
/// first use; every input call returns only after the compositor processed it.
#[async_trait]
pub trait InputSession: Send + Sync {
    /// Layout names of the seat keymap.
    fn layouts(&self) -> Vec<String>;

    /// Keystrokes for `text` with the operator's layout; `Unreachable` lists
    /// characters the layout cannot type.
    fn plan_text(&self, text: &str) -> Result<Vec<KeyStroke>, BackendError>;

    /// The keystroke for a chord.
    fn plan_chord(&self, chord: &Chord) -> Result<KeyStroke, BackendError>;

    /// Presses and releases one key with its modifiers (releases everything on error).
    async fn key(&self, stroke: KeyStroke) -> Result<(), BackendError>;

    /// Moves the pointer to `to` (desktop pixels) within the layout box `layout`.
    async fn pointer_move(&self, to: DesktopPoint, layout: Rect) -> Result<(), BackendError>;

    /// Presses or releases a pointer button (releases everything on error).
    async fn pointer_button(&self, button: Button, pressed: bool) -> Result<(), BackendError>;

    /// Vertical wheel notches; positive scrolls down.
    async fn wheel(&self, steps: i32) -> Result<(), BackendError>;

    /// Input events that were not ours since the last call (`None`: this
    /// session cannot tell). Resets the counter.
    fn take_foreign_activity(&self) -> Option<u32>;

    /// Releases every pressed key and button and clears the modifiers.
    async fn release_all(&self) -> Result<(), BackendError>;
}

/// Session-level facilities outside the compositor: Wayland socket, D-Bus,
/// the accessibility bus and the logind lock state.
#[async_trait]
pub trait SessionProbe: Send + Sync + 'static {
    /// Session lock state; `None` when it cannot be determined.
    async fn locked(&self) -> Option<bool>;

    /// Session doctor checks (read-only; never changes desktop state).
    async fn doctor(&self) -> Vec<DoctorCheck>;
}

/// One encoded window frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Captures single windows, including ones on hidden workspaces.
#[async_trait]
pub trait WindowCapture: Send + Sync + 'static {
    /// Captures the toplevel `toplevel_id` (see [`WindowInfo::toplevel_id`]),
    /// downscaled to at most `max_width` pixels wide.
    async fn capture(&self, toplevel_id: &str, max_width: u32) -> Result<Frame, BackendError>;
}

/// Elements read from one window's accessibility tree.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementTree {
    /// Elements in tree order, `#1` first, bounds in desktop coordinates.
    pub elements: Vec<Element>,
    /// The walk stopped at a node, depth or time budget, or at `limit`.
    pub truncated: bool,
}

/// A background element action (assist mode; design §5).
#[derive(Debug, Clone, PartialEq)]
pub enum ElementAction {
    /// Default action (`press #N`).
    Press,
    /// Focus inside the application (`focus #N`).
    Focus,
    /// Toggle (`check #N`).
    Toggle,
    /// Select within the parent (`select #N`).
    Select,
    /// Set the value (`value #N 42`).
    SetValue(f64),
    /// Scroll the element into view (`scroll #N up|down [n]`).
    Scroll {
        /// Requested direction.
        dir: ScrollDir,
        /// Requested repeat count.
        amount: u32,
    },
    /// Replace the text (`set #N "…"`).
    SetText(String),
    /// Insert at the caret (`insert #N "…"`).
    InsertText(String),
}

impl ElementAction {
    /// Short name for logs and details.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Focus => "focus",
            Self::Toggle => "toggle",
            Self::Select => "select",
            Self::SetValue(_) => "set value",
            Self::Scroll { .. } => "scroll",
            Self::SetText(_) => "set text",
            Self::InsertText(_) => "insert text",
        }
    }
}

/// Reads and acts on accessibility trees. Implementations keep
/// the native node handles of each walk under its snapshot id, so `#N` can be
/// resolved later without trusting the caller.
#[async_trait]
pub trait Accessibility: Send + Sync + 'static {
    /// Whether the session's accessibility bus is enabled (`None`: unknown).
    async fn enabled(&self) -> Option<bool>;

    /// Walks `window`'s tree into at most `limit` elements and remembers the
    /// node handles under `snapshot`. `Ok(None)`: no accessible frame matches
    /// the window (toolkit without a11y, or started before it was enabled).
    async fn walk(
        &self,
        snapshot: &str,
        window: &WindowInfo,
        limit: usize,
    ) -> Result<Option<ElementTree>, BackendError>;

    /// Drops the handles of every snapshot for which `keep` is false.
    fn retain(&self, keep: &(dyn Fn(&str) -> bool + Sync));

    /// Live identity of `element` of `snapshot`, resolved only through the
    /// handles stored by [`Accessibility::walk`]; `window` is the live window
    /// (its position gives desktop bounds). `NotFound` when the handles are gone.
    async fn identity(
        &self,
        snapshot: &str,
        element: ElementRef,
        window: &WindowInfo,
    ) -> Result<ElementIdentity, BackendError> {
        let _ = (snapshot, element, window);
        unsupported("element identity")
    }

    /// Checks without touching the application whether `action` can run on
    /// the element (interfaces seen by the walk). Used by dry runs;
    /// `Unsupported` means only pilot input can do it.
    fn check_action(
        &self,
        snapshot: &str,
        element: ElementRef,
        action: &ElementAction,
    ) -> Result<(), BackendError> {
        let _ = (snapshot, element, action);
        Ok(())
    }

    /// Runs `action` on the element in the background and returns a short
    /// detail (e.g. the action name used). `Unsupported` means the element
    /// lacks the interface (→ `needs_pilot`).
    async fn perform(
        &self,
        snapshot: &str,
        element: ElementRef,
        action: &ElementAction,
    ) -> Result<String, BackendError> {
        let _ = (snapshot, element, action);
        unsupported("element actions")
    }

    /// The line at the caret of `window`'s focused text element (a terminal
    /// that exposes AT-SPI `Text`), for a confirmation prompt. `Ok(None)`:
    /// nothing readable. Never logged.
    async fn focused_line(&self, window: &WindowInfo) -> Result<Option<String>, BackendError> {
        let _ = window;
        Ok(None)
    }

    /// Names of the items selected in `window`'s views (AT-SPI `Selection`
    /// on lists, tables, trees and icon views), at most `max`. `Ok(None)`:
    /// no view exposes a selection (e.g. folio's file list).
    async fn selected_names(
        &self,
        window: &WindowInfo,
        max: usize,
    ) -> Result<Option<Vec<String>>, BackendError> {
        let _ = (window, max);
        Ok(None)
    }
}

/// What the operator is asked to confirm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptRequest {
    /// The command line, canonical form.
    pub line: String,
    /// Target window class, when there is one.
    pub window_class: Option<String>,
    /// Target window title, when there is one.
    pub window_title: Option<String>,
    /// Target element (`#N role "name"`), when there is one.
    pub target: Option<String>,
    /// Extra lines for the operator, e.g. the terminal command being
    /// submitted or the files selected for deletion. Never logged.
    pub details: Vec<String>,
    /// Why confirmation is needed (policy message).
    pub reason: String,
}

/// How a confirmation prompt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptOutcome {
    /// The operator chose Allow.
    Allow,
    /// The operator chose Deny.
    Deny,
    /// The prompt was dismissed without a choice.
    Closed,
    /// Nobody answered in time (the prompt was withdrawn).
    Timeout,
    /// `stop` was called while waiting (the prompt was withdrawn).
    Cancelled,
    /// No prompt could be shown.
    Unavailable(String),
}

/// Asks the operator to allow one action (design §6 prompt flow). Only the
/// operator's click can produce [`PromptOutcome::Allow`]: implementations
/// must not accept approval from any other input.
#[async_trait]
pub trait ConfirmPrompt: Send + Sync + 'static {
    /// Shows the prompt and waits up to `timeout` for an answer, checking
    /// `cancelled` periodically. The prompt is withdrawn on timeout or cancel.
    async fn confirm(
        &self,
        req: &PromptRequest,
        timeout: Duration,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> PromptOutcome;
}

/// Builds a [`DoctorCheck`].
pub fn check(name: &str, status: CheckStatus, detail: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        name: name.to_owned(),
        status,
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::{Rect, WindowRef};

    fn win(n: u32, ws: &str) -> WindowInfo {
        WindowInfo {
            id: WindowRef::new(n).unwrap(),
            address: format!("0x{n}"),
            pid: n,
            class: "c".into(),
            title: "t".into(),
            workspace: ws.into(),
            monitor: "m".into(),
            geometry: Rect::default(),
            focused: false,
            a11y: false,
            toplevel_id: None,
            focus_rank: None,
        }
    }

    #[test]
    fn filter_keeps_only_matching_workspace() {
        let mut d = Desktop {
            windows: vec![win(1, "1"), win(2, "special:gents"), win(3, "1")],
            ..Default::default()
        };
        d.filter_workspace("1");
        assert_eq!(d.windows.iter().map(|w| w.pid).collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn check_builder() {
        let c = check("x", CheckStatus::Warn, "hint");
        assert_eq!(
            (c.name.as_str(), c.status, c.detail.as_str()),
            ("x", CheckStatus::Warn, "hint")
        );
    }
}
