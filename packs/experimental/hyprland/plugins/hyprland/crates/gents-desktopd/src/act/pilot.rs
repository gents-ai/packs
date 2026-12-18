//! Pilot mode (design §0.2 "borrow focus", §3 pilot lease, §5, §6).
//!
//! **Lease.** A pilot `act` holds the exclusive pilot lease
//! ([`super::Activity::try_pilot`], status `pilot`) for the whole batch.
//! [`Pilot::start`] records the cursor position, opens the virtual-input
//! session (seat keymap + operator-activity watch, no device yet) and shows
//! the red "agent is driving" notification. [`Pilot::finish`] is the restore
//! guard: `act` calls it after the lines on every exit path (done, failed
//! line, stop, takeover, panic). It releases all keys and buttons, destroys
//! the devices, removes the window borders, puts the view and focus in their
//! end state and replaces the notification with a short "stopped driving"
//! note. The end state depends on follow view ([`crate::view`]) for this
//! call (`view: background`, or the daemon default off, is "follow off"):
//!
//! - **Follow off:** the operator's focused window, workspace and the agent
//!   workspace visibility are restored as they were.
//! - **Follow on:** the view is never switched back away from the agent
//!   workspace (the operator is watching). Keyboard focus goes back to the
//!   operator's previously focused window only when that window is in view
//!   (e.g. on another monitor); otherwise it stays on the agent window. If
//!   the agent workspace is not in view at the end (the batch drove a window
//!   elsewhere), the full restore applies.
//!
//! **Borrow focus.** Before the first input that needs another window, the
//! operator's focused window, workspace and agent-workspace visibility are
//! recorded (with follow on, already before the view switch); a hidden
//! special workspace of the target is shown and the target focused, in one
//! atomic Lua `dispatch function() … end`. With follow on the agent
//! workspace is already in view, so only the focus moves. Input is only
//! sent while the target is the focused window: if focus moves away from
//! the window the batch last focused, the batch stops (`focus_lost`)
//! instead of stealing it back.
//!
//! **Takeover.** Before every input step (and between keystrokes and drag
//! steps): the stop latch, a pending confirmation prompt, foreign input
//! reported by the session (input-idle notification, attributed by
//! ordering; see `backend_wayland::input`) and the compositor cursor
//! position, which must stay within 2 px of where the last virtual motion
//! left it (or of the lease start). Any of them ends the batch; the rest is
//! skipped with the same code. The baseline is re-armed after our own focus
//! changes, after every view switch (follow, `show agent`, `hide agent`: the
//! compositor may warp the cursor) and after confirmation prompts (answering
//! one moves the pointer).
//!
//! Typed text is never logged; details report counts only.

use std::time::{Duration, Instant};

use desktop_backend::{Desktop, FocusStep, InputSession};
use desktop_core::grammar::{Button, Chord, Command, Mods};
use desktop_core::policy::Reason;
use desktop_core::protocol::{Element, ElementRef, PilotReport, WindowInfo, codes};
use desktop_core::snapshot::StoredSnapshot;
use desktop_core::workspace::selector_for;
use desktop_core::{DesktopPoint, ImageMap, Rect, coords};

use super::{ActDeps, Out, backend_out};
use crate::view::{View, in_view};

/// Text of the driving notification (also the key to dismiss it).
pub const DRIVING_TEXT: &str =
    "gents agent is driving: move the mouse or press SUPER+CTRL+ALT+Escape to stop";
/// Text of the short note shown when the lease ends.
pub const ENDED_TEXT: &str = "gents agent stopped driving";
/// Pointer movement (logical px) that counts as the operator taking over.
pub const TAKEOVER_PX: f64 = 2.0;
/// Re-check the focused window every this many keystrokes.
const FOCUS_CHECK_EVERY: usize = 8;
const FOCUS_POLL: Duration = Duration::from_millis(25);
const CLICK_HOLD: Duration = Duration::from_millis(30);
const DOUBLE_CLICK_GAP: Duration = Duration::from_millis(90);
const DRAG_STEPS: u32 = 10;
const DRAG_STEP_DELAY: Duration = Duration::from_millis(16);
const LOCK_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const RESTORE_ATTEMPTS: usize = 3;

/// Why input stopped.
#[derive(Debug)]
struct Abort {
    code: &'static str,
    detail: String,
}

impl Abort {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }

    /// `skipped` when nothing of the line was sent, `failed` after partial input.
    fn out(self, partial: Option<String>) -> Out {
        match partial {
            None => Out::skipped(self.code, self.detail),
            Some(p) => Out::failed(self.code, format!("{p}, then: {}", self.detail)),
        }
    }
}

/// The operator's view before the first borrow.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedFocus {
    window: Option<String>,
    workspace: Option<String>,
    agent_shown: bool,
}

impl SavedFocus {
    fn of(d: &Desktop, view: &View) -> Self {
        Self {
            window: d
                .windows
                .iter()
                .find(|w| w.focused)
                .map(|w| w.address.clone()),
            workspace: d
                .monitors
                .iter()
                .find(|m| m.focused)
                .map(|m| m.active_workspace.clone()),
            agent_shown: view.agent_shown(d),
        }
    }
}

/// State of one pilot lease.
pub struct Pilot {
    session: Result<Box<dyn InputSession>, String>,
    indicator: Result<(), String>,
    /// Where the pointer must be (last virtual motion, or lease start).
    expected: Option<DesktopPoint>,
    saved: Option<SavedFocus>,
    /// Focus was borrowed at least once.
    borrowed: bool,
    /// The window this batch last gave (or found with) keyboard focus.
    driving: Option<String>,
    /// Windows this batch focused.
    focused_by_us: Vec<String>,
    /// Windows with the pilot border.
    marked: Vec<String>,
    /// This call follows the agent (keep the view at the end).
    follow: bool,
    /// The daemon changed the desktop since the baseline was read; the next
    /// check waits for it to settle and re-reads the baseline first.
    stale: bool,
    notes: Vec<String>,
}

fn dist(a: DesktopPoint, b: DesktopPoint) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn fmt_point(p: DesktopPoint) -> String {
    format!("({:.0}, {:.0})", p.x, p.y)
}

/// Bounding box of all monitors (the virtual pointer's layout box).
pub fn layout_box(d: &Desktop) -> Option<Rect> {
    let mut it = d.monitors.iter().map(|m| m.geometry);
    let first = it.next()?;
    let (mut x0, mut y0) = (i64::from(first.x), i64::from(first.y));
    let (mut x1, mut y1) = (x0 + i64::from(first.w), y0 + i64::from(first.h));
    for g in it {
        x0 = x0.min(i64::from(g.x));
        y0 = y0.min(i64::from(g.y));
        x1 = x1.max(i64::from(g.x) + i64::from(g.w));
        y1 = y1.max(i64::from(g.y) + i64::from(g.h));
    }
    Some(Rect::new(
        i32::try_from(x0).ok()?,
        i32::try_from(y0).ok()?,
        u32::try_from(x1 - x0).ok()?,
        u32::try_from(y1 - y0).ok()?,
    ))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = i64::from(a.x).max(i64::from(b.x));
    let y0 = i64::from(a.y).max(i64::from(b.y));
    let x1 = (i64::from(a.x) + i64::from(a.w)).min(i64::from(b.x) + i64::from(b.w));
    let y1 = (i64::from(a.y) + i64::from(a.h)).min(i64::from(b.y) + i64::from(b.h));
    (x1 > x0 && y1 > y0).then(|| {
        Rect::new(
            i32::try_from(x0).unwrap_or(i32::MAX),
            i32::try_from(y0).unwrap_or(i32::MAX),
            u32::try_from(x1 - x0).unwrap_or(0),
            u32::try_from(y1 - y0).unwrap_or(0),
        )
    })
}

/// Maps a pointer command's `@x,y` points through the snapshot's image map
/// against the **live** window (`window_moved` when it moved, resized or
/// changed scale) and refuses points outside the visible part of the window
/// (`outside_window`).
pub fn map_points(
    cmd: &Command,
    map: Option<&ImageMap>,
    window: &WindowInfo,
    desktop: &Desktop,
) -> Result<Vec<DesktopPoint>, Out> {
    let map = map.ok_or_else(|| {
        Out::failed(
            codes::UNSUPPORTED,
            "the snapshot has no image, so @x,y cannot be mapped; observe with image: true",
        )
    })?;
    let monitor = desktop
        .monitors
        .iter()
        .find(|m| m.name == window.monitor)
        .ok_or_else(|| {
            Out::failed(
                codes::WINDOW_MOVED,
                format!(
                    "monitor {} of {} is gone; re-observe",
                    window.monitor, window.id
                ),
            )
        })?;
    let live = coords::LiveWindow {
        geometry: window.geometry,
        monitor_scale: monitor.scale,
    };
    let visible = intersect(window.geometry, monitor.geometry);
    cmd.points()
        .into_iter()
        .map(|p| {
            let d = map.map_checked(p, &live).map_err(|e| match e {
                coords::CoordError::WindowMoved { .. }
                | coords::CoordError::ScaleChanged { .. } => {
                    Out::failed(codes::WINDOW_MOVED, e.to_string())
                }
                e => Out::failed(codes::OUTSIDE_WINDOW, e.to_string()),
            })?;
            if !visible.is_some_and(|v| v.contains(d)) {
                return Err(Out::failed(
                    codes::OUTSIDE_WINDOW,
                    format!(
                        "{p} maps to {} outside the visible part of {} {}",
                        fmt_point(d),
                        window.id,
                        visible.map_or_else(|| "(off-screen)".to_owned(), |v| v.to_string())
                    ),
                ));
            }
            Ok(d)
        })
        .collect()
}

/// Target of `type` / `key` without `to` in pilot (and as predicted by a dry
/// run): the window the batch drives, else the snapshot's window (same
/// address and pid), else the focused window.
pub fn keyboard_target(
    driving: Option<&str>,
    snapshot: Option<&StoredSnapshot>,
    desktop: &Desktop,
) -> Option<WindowInfo> {
    let by = |addr: &str, pid: Option<u32>| {
        desktop
            .windows
            .iter()
            .find(|w| w.address == addr && pid.is_none_or(|p| p == w.pid))
            .cloned()
    };
    driving
        .and_then(|a| by(a, None))
        .or_else(|| snapshot.and_then(|s| by(&s.window.address, Some(s.window.pid))))
        .or_else(|| desktop.windows.iter().find(|w| w.focused).cloned())
}

/// Session lock: compositor first, then logind; unknown counts as unlocked
/// (the HTTP layer already refused a locked session at the start).
async fn locked(deps: &ActDeps<'_>) -> bool {
    let probe = async {
        match deps.compositor.locked().await {
            Some(l) => Some(l),
            None => match deps.session {
                Some(s) => s.locked().await,
                None => None,
            },
        }
    };
    tokio::time::timeout(LOCK_PROBE_TIMEOUT, probe)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn chord_ctrl_a() -> Chord {
    Chord {
        mods: Mods::CTRL,
        key: "a".to_owned(),
    }
}

impl Pilot {
    /// Starts the lease: cursor baseline, input session, indicator.
    pub async fn start(deps: &ActDeps<'_>, follow: bool) -> Self {
        let expected = deps.compositor.cursor_pos().await.ok();
        let session = match deps.input {
            None => Err("virtual input is not available in this daemon".to_owned()),
            Some(i) => i.open().await.map_err(|e| e.to_string()),
        };
        let indicator = deps
            .compositor
            .show_driving(DRIVING_TEXT, indicator_timeout(deps))
            .await
            .map_err(|e| e.to_string());
        if let Ok(s) = &session {
            s.take_foreign_activity();
        }
        tracing::info!(
            input = session.is_ok(),
            indicator = indicator.is_ok(),
            "pilot lease started"
        );
        if let Err(e) = &session {
            tracing::warn!("pilot input unavailable: {e}");
        }
        Self {
            session,
            indicator,
            expected,
            saved: None,
            borrowed: false,
            driving: None,
            focused_by_us: Vec::new(),
            marked: Vec::new(),
            follow,
            stale: false,
            notes: Vec::new(),
        }
    }

    /// The window this batch drives, if any.
    pub fn driving(&self) -> Option<&str> {
        self.driving.as_deref()
    }

    fn session(&self) -> Result<&dyn InputSession, Abort> {
        self.session.as_deref().map_err(|e| {
            Abort::new(
                codes::INPUT_UNAVAILABLE,
                format!("virtual input is unavailable: {e}"),
            )
        })
    }

    /// Records the operator's focus before the daemon changes the view
    /// (follow), unless it was recorded already.
    pub fn note_operator(&mut self, d: &Desktop, view: &View) {
        if self.saved.is_none() {
            self.saved = Some(SavedFocus::of(d, view));
        }
    }

    /// After a view switch: the compositor may have warped the cursor, which
    /// is not the operator taking over.
    pub async fn rebaseline_after_view(&mut self, deps: &ActDeps<'_>) {
        let _ = deps;
        self.own_change();
    }

    /// Marks the baseline stale after a change the daemon made itself.
    pub fn own_change(&mut self) {
        self.stale = true;
    }

    /// After our own prompt: re-arm the takeover baseline and the indicator.
    pub async fn after_prompt(&mut self, deps: &ActDeps<'_>) {
        self.own_change();
        self.rebaseline(deps).await;
        if self.indicator.is_ok()
            && let Err(e) = deps
                .compositor
                .show_driving(DRIVING_TEXT, indicator_timeout(deps))
                .await
        {
            self.notes.push(format!("re-showing the indicator: {e}"));
        }
    }

    async fn rebaseline(&mut self, deps: &ActDeps<'_>) {
        if self.stale && !deps.config.own_settle.is_zero() {
            tokio::time::sleep(deps.config.own_settle).await;
        }
        self.stale = false;
        if let Ok(p) = deps.compositor.cursor_pos().await {
            self.expected = Some(p);
        }
        if let Ok(s) = &self.session {
            s.take_foreign_activity();
        }
    }

    /// Stop, prompt and takeover checks (cheap: one cursor query).
    async fn check(&mut self, deps: &ActDeps<'_>, started: u64) -> Result<(), Abort> {
        if deps.latch.still_current(started).is_err() {
            return Err(Abort::new(codes::STOPPED, "stop was called"));
        }
        if deps.activity.prompt_pending() {
            return Err(Abort::new(
                codes::PROMPT_PENDING,
                "a confirmation prompt is waiting for the operator; no input is sent while it is up",
            ));
        }
        if self.stale {
            self.rebaseline(deps).await;
        }
        let foreign = self.session()?.take_foreign_activity();
        if let Some(n) = foreign.filter(|n| *n > 0) {
            return Err(Abort::new(
                codes::OPERATOR_TOOK_OVER,
                format!(
                    "the operator used the keyboard or pointer ({n} input event(s) not from the agent); stopped driving"
                ),
            ));
        }
        let now = deps.compositor.cursor_pos().await.map_err(|e| {
            Abort::new(
                codes::INPUT_UNAVAILABLE,
                format!("cannot read the cursor position ({e}); refusing input"),
            )
        })?;
        let expected = *self.expected.get_or_insert(now);
        if dist(now, expected) > TAKEOVER_PX {
            return Err(Abort::new(
                codes::OPERATOR_TOOK_OVER,
                format!(
                    "the pointer moved from {} to {} (the operator took over); stopped driving",
                    fmt_point(expected),
                    fmt_point(now)
                ),
            ));
        }
        Ok(())
    }

    /// Everything before an input line: indicator, session, lock, then [`Self::check`].
    async fn preflight(&mut self, deps: &ActDeps<'_>, started: u64) -> Result<(), Out> {
        if let Err(e) = &self.indicator {
            return Err(Out::failed(
                codes::INDICATOR_FAILED,
                format!(
                    "the driving indicator could not be shown ({e}); no input is sent without it"
                ),
            ));
        }
        self.session().map_err(|a| Out::failed(a.code, a.detail))?;
        if locked(deps).await {
            return Err(Out::skipped(
                codes::LOCKED,
                "the session is locked; nothing is typed or clicked while it is",
            ));
        }
        self.check(deps, started).await.map_err(|a| a.out(None))
    }

    /// The focused window is still the one we drive.
    async fn check_focus(&self, deps: &ActDeps<'_>, address: &str) -> Result<(), Abort> {
        let d = deps
            .compositor
            .desktop()
            .await
            .map_err(|e| Abort::new(codes::BACKEND_ERROR, format!("reading windows: {e}")))?;
        match d.windows.iter().find(|w| w.focused) {
            Some(w) if w.address == address => Ok(()),
            other => Err(Abort::new(
                codes::FOCUS_LOST,
                format!(
                    "keyboard focus moved to {}; stopped driving",
                    other.map_or_else(
                        || "no window".to_owned(),
                        |w| format!("{} ({})", w.id, w.class)
                    )
                ),
            )),
        }
    }

    /// Makes `target` the focused window (borrowing focus if needed) and
    /// returns it live with the desktop it was read from.
    async fn ensure_focus(
        &mut self,
        deps: &ActDeps<'_>,
        target: &WindowInfo,
    ) -> Result<(WindowInfo, Desktop), Out> {
        let desktop = deps
            .compositor
            .desktop()
            .await
            .map_err(|e| backend_out(&e, "reading windows"))?;
        let live = desktop
            .windows
            .iter()
            .find(|w| w.address == target.address && w.pid == target.pid)
            .cloned()
            .ok_or_else(|| {
                Out::failed(
                    codes::TARGET_CHANGED,
                    format!(
                        "target changed: window {} ({}) is gone; re-observe",
                        target.id, target.address
                    ),
                )
            })?;
        let focused = desktop
            .windows
            .iter()
            .find(|w| w.focused)
            .map(|w| w.address.clone());
        if focused.as_deref() == Some(live.address.as_str()) {
            self.driving = Some(live.address.clone());
            return Ok((live, desktop));
        }
        if let Some(d) = &self.driving
            && focused.as_deref() != Some(d.as_str())
        {
            return Err(Out::skipped(
                codes::FOCUS_LOST,
                format!(
                    "keyboard focus left the window the agent was driving ({d}); stopped driving"
                ),
            ));
        }
        if self.saved.is_none() {
            self.saved = Some(SavedFocus::of(&desktop, deps.view));
        }
        self.borrowed = true;
        let mut steps = Vec::new();
        if let Some(name) = live.workspace.strip_prefix("special:")
            && !special_shown(&desktop, &live.workspace)
        {
            steps.push(FocusStep::ToggleSpecial(name.to_owned()));
        }
        steps.push(FocusStep::Window(live.address.clone()));
        if !self.focused_by_us.contains(&live.address) {
            self.focused_by_us.push(live.address.clone());
        }
        if let Err(e) = deps.compositor.focus(&steps).await {
            return Err(Out::skipped(
                codes::FOCUS_LOST,
                format!("could not focus {} ({}): {e}", live.id, live.class),
            ));
        }
        if !self.marked.contains(&live.address) {
            match deps.compositor.mark_window(&live.address, true).await {
                Ok(()) => self.marked.push(live.address.clone()),
                Err(e) => self.notes.push(format!("no border on {}: {e}", live.id)),
            }
        }
        let end = Instant::now() + deps.config.focus_settle;
        loop {
            let d = deps
                .compositor
                .desktop()
                .await
                .map_err(|e| backend_out(&e, "reading windows"))?;
            if let Some(w) = d
                .windows
                .iter()
                .find(|w| w.focused && w.address == live.address)
                .cloned()
            {
                self.driving = Some(w.address.clone());
                // Focusing may warp the cursor; that is ours, not the operator's.
                self.own_change();
                self.rebaseline(deps).await;
                return Ok((w, d));
            }
            if Instant::now() >= end {
                return Err(Out::skipped(
                    codes::FOCUS_LOST,
                    format!(
                        "{} ({}) did not get keyboard focus within {} ms",
                        live.id,
                        live.class,
                        deps.config.focus_settle.as_millis()
                    ),
                ));
            }
            tokio::time::sleep(FOCUS_POLL).await;
        }
    }

    /// Sends keystrokes with checks between them; `Err((sent, why))`.
    async fn send_keys(
        &mut self,
        deps: &ActDeps<'_>,
        started: u64,
        strokes: &[desktop_backend::KeyStroke],
        address: &str,
    ) -> Result<(), (usize, Abort)> {
        for (i, s) in strokes.iter().enumerate() {
            if i > 0 {
                self.check(deps, started).await.map_err(|a| (i, a))?;
                if i % FOCUS_CHECK_EVERY == 0 {
                    self.check_focus(deps, address).await.map_err(|a| (i, a))?;
                }
            }
            let session = self.session().map_err(|a| (i, a))?;
            if let Err(e) = session.key(*s).await {
                let _ = session.release_all().await;
                return Err((
                    i,
                    Abort::new(codes::BACKEND_ERROR, format!("virtual keyboard: {e}")),
                ));
            }
        }
        Ok(())
    }

    /// Re-checks the chord against the live compositor binds (fail closed).
    async fn bind_free(deps: &ActDeps<'_>, chord: &Chord) -> Result<(), Out> {
        match deps.compositor.binds().await {
            Ok(b) if !b.contains(chord) => Ok(()),
            Ok(_) => Err(Out::denied(Reason::CompositorBind)),
            Err(e) => {
                tracing::warn!("cannot read compositor binds: {e}");
                Err(Out::denied(Reason::CompositorBind))
            }
        }
    }

    /// `type`, `key`, `click`, `drag`, `move`, `wheel` into `target`.
    pub async fn input(
        &mut self,
        deps: &ActDeps<'_>,
        started: u64,
        cmd: &Command,
        target: &WindowInfo,
        map: Option<ImageMap>,
    ) -> Out {
        if let Err(o) = self.preflight(deps, started).await {
            return o;
        }
        match cmd {
            Command::Type(text) => self.type_text(deps, started, text, target).await,
            Command::Key { chord, .. } => self.key(deps, chord, target).await,
            c if c.is_pointer() => self.pointer(deps, started, c, target, map).await,
            c => Out::failed(
                codes::UNSUPPORTED,
                format!("`{}` is not pilot input", c.verb()),
            ),
        }
    }

    async fn type_text(
        &mut self,
        deps: &ActDeps<'_>,
        started: u64,
        text: &str,
        target: &WindowInfo,
    ) -> Out {
        // Map first: an unreachable character fails before focus is borrowed.
        let strokes = match self.session().map(|s| s.plan_text(text)) {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return backend_out(&e, "type"),
            Err(a) => return a.out(None),
        };
        let (live, _) = match self.ensure_focus(deps, target).await {
            Ok(x) => x,
            Err(o) => return o,
        };
        match self.send_keys(deps, started, &strokes, &live.address).await {
            Ok(()) => Out::done(format!(
                "typed {} key(s) into {} ({})",
                strokes.len(),
                live.id,
                live.class
            )),
            Err((sent, a)) => a.out(
                (sent > 0)
                    .then(|| format!("typed {sent} of {} key(s) into {}", strokes.len(), live.id)),
            ),
        }
    }

    async fn key(&mut self, deps: &ActDeps<'_>, chord: &Chord, target: &WindowInfo) -> Out {
        let stroke = match self.session().map(|s| s.plan_chord(chord)) {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return backend_out(&e, &format!("key {chord}")),
            Err(a) => return a.out(None),
        };
        let (live, _) = match self.ensure_focus(deps, target).await {
            Ok(x) => x,
            Err(o) => return o,
        };
        // Binds can change at any time: check right before sending.
        if let Err(o) = Self::bind_free(deps, chord).await {
            return o;
        }
        let session = match self.session() {
            Ok(s) => s,
            Err(a) => return a.out(None),
        };
        if let Err(e) = session.key(stroke).await {
            let _ = session.release_all().await;
            return backend_out(&e, "virtual keyboard");
        }
        Out::done(format!("sent {chord} to {} ({})", live.id, live.class))
    }

    async fn pointer(
        &mut self,
        deps: &ActDeps<'_>,
        started: u64,
        cmd: &Command,
        target: &WindowInfo,
        map: Option<ImageMap>,
    ) -> Out {
        // Fail fast against the current geometry before borrowing focus …
        match deps.compositor.desktop().await {
            Ok(d) => {
                if let Some(w) = d.windows.iter().find(|w| w.address == target.address)
                    && let Err(o) = map_points(cmd, map.as_ref(), w, &d)
                {
                    return o;
                }
            }
            Err(e) => return backend_out(&e, "reading windows"),
        }
        let (live, desktop) = match self.ensure_focus(deps, target).await {
            Ok(x) => x,
            Err(o) => return o,
        };
        // … and map again against the geometry after any workspace change.
        let points = match map_points(cmd, map.as_ref(), &live, &desktop) {
            Ok(p) => p,
            Err(o) => return o,
        };
        let Some(layout) = layout_box(&desktop) else {
            return Out::failed(codes::BACKEND_ERROR, "no monitors");
        };
        let r = self
            .pointer_steps(deps, started, cmd, &points, layout)
            .await;
        if r.is_err()
            && let Ok(s) = self.session()
        {
            let _ = s.release_all().await;
        }
        match r {
            Ok(what) => Out::done(format!("{what} in {} ({})", live.id, live.class)),
            Err((partial, a)) => a.out(partial.then(|| format!("{} partly done", cmd.verb()))),
        }
    }

    /// Moves the pointer and checks it landed there (else: takeover).
    async fn move_to(
        &mut self,
        deps: &ActDeps<'_>,
        p: DesktopPoint,
        layout: Rect,
    ) -> Result<(), Abort> {
        self.session()?
            .pointer_move(p, layout)
            .await
            .map_err(|e| Abort::new(codes::BACKEND_ERROR, format!("virtual pointer: {e}")))?;
        let landed = deps.compositor.cursor_pos().await.map_err(|e| {
            Abort::new(
                codes::INPUT_UNAVAILABLE,
                format!("cannot read the cursor position ({e})"),
            )
        })?;
        let want = DesktopPoint {
            x: p.x.floor(),
            y: p.y.floor(),
        };
        if dist(landed, want) > TAKEOVER_PX {
            return Err(Abort::new(
                codes::OPERATOR_TOOK_OVER,
                format!(
                    "the pointer is at {} instead of {} (the operator took over); stopped driving",
                    fmt_point(landed),
                    fmt_point(want)
                ),
            ));
        }
        self.expected = Some(landed);
        Ok(())
    }

    async fn button(&self, b: Button, pressed: bool) -> Result<(), Abort> {
        self.session()?
            .pointer_button(b, pressed)
            .await
            .map_err(|e| Abort::new(codes::BACKEND_ERROR, format!("virtual pointer: {e}")))
    }

    /// Returns a description, or `(partial, why)`.
    async fn pointer_steps(
        &mut self,
        deps: &ActDeps<'_>,
        started: u64,
        cmd: &Command,
        points: &[DesktopPoint],
        layout: Rect,
    ) -> Result<String, (bool, Abort)> {
        let first = *points
            .first()
            .ok_or_else(|| (false, Abort::new(codes::UNSUPPORTED, "no point")))?;
        self.move_to(deps, first, layout)
            .await
            .map_err(|a| (false, a))?;
        match cmd {
            Command::Move(at) => Ok(format!("moved the pointer to {at} {}", fmt_point(first))),
            Command::Click { at, button, double } => {
                let clicks = if *double { 2 } else { 1 };
                for i in 0..clicks {
                    if i > 0 {
                        tokio::time::sleep(DOUBLE_CLICK_GAP).await;
                    }
                    self.check(deps, started).await.map_err(|a| (true, a))?;
                    self.button(*button, true).await.map_err(|a| (true, a))?;
                    tokio::time::sleep(CLICK_HOLD).await;
                    self.button(*button, false).await.map_err(|a| (true, a))?;
                }
                Ok(format!(
                    "{} {button:?} at {at} {}",
                    if *double { "double-clicked" } else { "clicked" },
                    fmt_point(first)
                ))
            }
            Command::Wheel { at, dy } => {
                self.check(deps, started).await.map_err(|a| (true, a))?;
                self.session()
                    .map_err(|a| (true, a))?
                    .wheel(*dy)
                    .await
                    .map_err(|e| {
                        (
                            true,
                            Abort::new(codes::BACKEND_ERROR, format!("virtual pointer: {e}")),
                        )
                    })?;
                Ok(format!(
                    "scrolled {dy} notch(es) at {at} {}",
                    fmt_point(first)
                ))
            }
            Command::Drag { from, to } => {
                let end = *points
                    .get(1)
                    .ok_or_else(|| (true, Abort::new(codes::UNSUPPORTED, "no end point")))?;
                self.check(deps, started).await.map_err(|a| (true, a))?;
                self.button(Button::Left, true)
                    .await
                    .map_err(|a| (true, a))?;
                for k in 1..=DRAG_STEPS {
                    tokio::time::sleep(DRAG_STEP_DELAY).await;
                    self.check(deps, started).await.map_err(|a| (true, a))?;
                    let f = f64::from(k) / f64::from(DRAG_STEPS);
                    let p = DesktopPoint {
                        x: first.x + (end.x - first.x) * f,
                        y: first.y + (end.y - first.y) * f,
                    };
                    self.move_to(deps, p, layout).await.map_err(|a| (true, a))?;
                }
                self.button(Button::Left, false)
                    .await
                    .map_err(|a| (true, a))?;
                Ok(format!(
                    "dragged from {from} {} to {to} {}",
                    fmt_point(first),
                    fmt_point(end)
                ))
            }
            c => Err((
                false,
                Abort::new(
                    codes::UNSUPPORTED,
                    format!("`{}` is not a pointer command", c.verb()),
                ),
            )),
        }
    }

    /// Pilot `set`/`insert` on an element without `EditableText`: focus the
    /// window, `grab_focus` the element, verify it reports focus, then
    /// (`set`) `ctrl+a` and type, or (`insert`) type.
    #[allow(clippy::too_many_arguments)]
    pub async fn edit(
        &mut self,
        deps: &ActDeps<'_>,
        started: u64,
        snap: &StoredSnapshot,
        id: ElementRef,
        element: &Element,
        text: &str,
        replace: bool,
    ) -> Out {
        if let Err(o) = self.preflight(deps, started).await {
            return o;
        }
        let Some(a11y) = deps.a11y else {
            return Out::failed(codes::BACKEND_ERROR, "accessibility is not available");
        };
        let planned = self.session().map(|s| {
            let keys = s.plan_text(text);
            let select = replace.then(|| s.plan_chord(&chord_ctrl_a()));
            (keys, select)
        });
        let (strokes, select_all) = match planned {
            Ok((Ok(k), None)) => (k, None),
            Ok((Ok(k), Some(Ok(sel)))) => (k, Some(sel)),
            Ok((Err(e), _) | (_, Some(Err(e)))) => return backend_out(&e, element_verb(replace)),
            Err(a) => return a.out(None),
        };
        let (live, _) = match self.ensure_focus(deps, &snap.window).await {
            Ok(x) => x,
            Err(o) => return o,
        };
        if let Err(e) = a11y
            .perform(
                &snap.snapshot.id,
                id,
                &desktop_backend::ElementAction::Focus,
            )
            .await
        {
            return backend_out(&e, &format!("focusing {id}"));
        }
        let end = Instant::now() + deps.config.focus_settle;
        loop {
            match a11y.identity(&snap.snapshot.id, id, &live).await {
                Ok(i) if i.focused => break,
                Ok(_) => {}
                Err(e) => return backend_out(&e, &format!("checking focus of {id}")),
            }
            if Instant::now() >= end {
                return Out::failed(
                    codes::FOCUS_FAILED,
                    format!(
                        "{id} ({} {:?}) did not report keyboard focus after grab_focus; nothing was typed",
                        element.role, element.name
                    ),
                );
            }
            tokio::time::sleep(FOCUS_POLL).await;
        }
        let mut all = Vec::with_capacity(strokes.len() + 1);
        if let Some(sel) = select_all {
            if let Err(o) = Self::bind_free(deps, &chord_ctrl_a()).await {
                return o;
            }
            all.push(sel);
        }
        all.extend_from_slice(&strokes);
        match self.send_keys(deps, started, &all, &live.address).await {
            Ok(()) => Out::done(format!(
                "{} {id} ({} {:?}) with pilot input: focused it, {}typed {} key(s)",
                element_verb(replace),
                element.role,
                element.name,
                if replace {
                    "selected all (ctrl+a), "
                } else {
                    ""
                },
                strokes.len()
            )),
            Err((sent, a)) => {
                a.out((sent > 0).then(|| format!("sent {sent} of {} key(s) to {id}", all.len())))
            }
        }
    }

    /// The restore guard (see the module docs). Never fails; problems are
    /// reported in the [`PilotReport`].
    pub async fn finish(mut self, deps: &ActDeps<'_>, ended_by: Option<String>) -> PilotReport {
        let mut notes = std::mem::take(&mut self.notes);
        if let Ok(s) = &self.session
            && let Err(e) = s.release_all().await
        {
            notes.push(format!("releasing input: {e}"));
        }
        // Dropping the session destroys the virtual devices.
        self.session = Err("lease ended".into());
        let borrowed = self.borrowed;
        let mut restored = true;
        if let Some(saved) = self.saved.take() {
            match restore(deps, &saved, &self.focused_by_us, self.follow).await {
                Ok(note) => notes.push(note),
                Err(e) => {
                    restored = false;
                    notes.push(e);
                }
            }
        }
        for a in std::mem::take(&mut self.marked) {
            if let Err(e) = deps.compositor.mark_window(&a, false).await {
                notes.push(format!("border of {a} not reset: {e}"));
            }
        }
        if self.indicator.is_ok()
            && let Err(e) = deps.compositor.end_driving(DRIVING_TEXT, ENDED_TEXT).await
        {
            notes.push(format!("ending the indicator: {e}"));
        }
        tracing::info!(
            borrowed,
            restored,
            ended_by = ended_by.as_deref().unwrap_or("-"),
            "pilot lease ended"
        );
        PilotReport {
            borrowed_focus: borrowed,
            restored,
            ended_by,
            detail: if notes.is_empty() {
                "focus was never borrowed; nothing to restore".to_owned()
            } else {
                notes.join("; ")
            },
            recording: None,
        }
    }
}

fn element_verb(replace: bool) -> &'static str {
    if replace { "set" } else { "insert" }
}

fn indicator_timeout(deps: &ActDeps<'_>) -> Duration {
    deps.config.deadline + deps.config.prompt_timeout + Duration::from_secs(10)
}

/// Whether special workspace `name` (`special:…`) is shown on the focused monitor.
fn special_shown(d: &Desktop, name: &str) -> bool {
    let focused = d
        .monitors
        .iter()
        .find(|m| m.focused)
        .map(|m| m.name.as_str());
    d.workspaces
        .iter()
        .any(|w| w.name == name && w.visible && focused.is_none_or(|f| f == w.monitor))
}

/// Steps that bring the live desktop to the lease's end state; empty when
/// it is there. Focus is only moved back when it is still on a window this
/// batch focused (or on nothing, or inside the agent workspace that we
/// revealed): if the operator clicked somewhere else, that choice is kept.
///
/// Follow off: back to `saved` (window, workspace, agent visibility).
/// Follow on while the agent workspace is in view: the view stays; focus
/// returns to the saved window only if that window is in view.
fn restore_steps(
    saved: &SavedFocus,
    d: &Desktop,
    ours: &[String],
    view: &View,
    follow: bool,
) -> Vec<FocusStep> {
    let agent = view.agent();
    let mut steps = Vec::new();
    let shown = view.agent_shown(d);
    let keep_view = follow && shown;
    if !keep_view
        && shown
        && !saved.agent_shown
        && let Some(name) = agent.special_name()
    {
        // A named agent workspace is left by focusing the saved window or
        // workspace below.
        steps.push(FocusStep::ToggleSpecial(name.to_owned()));
    }
    let focused = d.windows.iter().find(|w| w.focused);
    let on_ours = match focused {
        None => true,
        Some(w) => ours.contains(&w.address) || (agent.is(&w.workspace) && !saved.agent_shown),
    };
    if !on_ours {
        return steps;
    }
    let saved_window = saved
        .window
        .as_deref()
        .and_then(|a| d.windows.iter().find(|w| w.address == a));
    if keep_view {
        if let Some(w) = saved_window
            && focused.is_none_or(|f| f.address != w.address)
            && in_view(d, w)
        {
            steps.push(FocusStep::Window(w.address.clone()));
        }
        return steps;
    }
    match saved_window {
        Some(w) if focused.is_none_or(|f| f.address != w.address) => {
            steps.push(FocusStep::Window(w.address.clone()));
        }
        Some(_) => {}
        None => {
            let active = d
                .monitors
                .iter()
                .find(|m| m.focused)
                .map(|m| m.active_workspace.as_str());
            if let Some(ws) = &saved.workspace
                && active != Some(ws.as_str())
            {
                steps.push(FocusStep::Workspace(selector_for(ws)));
            }
        }
    }
    steps
}

/// Applies [`restore_steps`] until the desktop matches (bounded retries).
async fn restore(
    deps: &ActDeps<'_>,
    saved: &SavedFocus,
    ours: &[String],
    follow: bool,
) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..=RESTORE_ATTEMPTS {
        let d = deps
            .compositor
            .desktop()
            .await
            .map_err(|e| format!("cannot read windows to restore focus: {e}"))?;
        let steps = restore_steps(saved, &d, ours, deps.view, follow);
        if steps.is_empty() {
            let agent = deps.view.agent();
            return Ok(if follow && deps.view.agent_shown(&d) {
                if attempt == 0 {
                    format!(
                        "follow view: the view stays on the agent workspace {agent}; focus stays on the agent window"
                    )
                } else {
                    format!(
                        "follow view: the view stays on the agent workspace {agent}; gave focus back to the operator's window {} (it is in view)",
                        saved.window.as_deref().unwrap_or("-")
                    )
                }
            } else if attempt == 0 {
                "the operator's focus and workspace were already in place".to_owned()
            } else {
                format!(
                    "restored the operator's {} and the agent workspace visibility",
                    saved
                        .window
                        .as_deref()
                        .map_or_else(|| "workspace".to_owned(), |w| format!("window {w}"))
                )
            });
        }
        if attempt == RESTORE_ATTEMPTS {
            break;
        }
        if let Err(e) = deps.compositor.focus(&steps).await {
            last_err = e.to_string();
        }
        tokio::time::sleep(FOCUS_POLL * u32::try_from(attempt + 1).unwrap_or(1)).await;
    }
    Err(format!(
        "could not fully restore the operator's focus ({}); check the agent workspace {}{}",
        if last_err.is_empty() {
            "the compositor did not apply it"
        } else {
            last_err.as_str()
        },
        deps.view.agent(),
        saved
            .window
            .as_deref()
            .map_or_else(String::new, |w| format!(" and window {w} is focused"))
    ))
}
