//! `/v1/observe` (design §4): one window as an image plus its accessibility
//! elements, kept as a snapshot that later `act` calls resolve `#N` against.
//!
//! Capture and the accessibility walk run concurrently. Privacy rules are
//! enforced here, before any pixel or element leaves the daemon.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use backend_atspi::{A11y, A11yError, ActionKind, Node, Walk, WalkOpts, WindowCtx, WindowHint};
use backend_wayland::{CaptureError, CaptureOpts, Capturer};
use desktop_backend::{
    Accessibility, BackendError, ElementAction, ElementTree, Frame, WindowCapture,
};
use desktop_core::AgentWorkspace;
use desktop_core::coords::ImageMap;
use desktop_core::policy::is_denied_class;
use desktop_core::protocol::{
    ElementRef, ErrorCode, ImagePayload, ObserveRequest, ObserveResponse, Snapshot, WindowInfo,
    WindowTarget,
};
use desktop_core::snapshot::{
    DEFAULT_TTL_MS, ElementIdentity, SnapshotStore, StoredSnapshot, snapshot_id,
};

use crate::server::ApiError;

/// Elements returned when the caller sets no `element_limit`.
pub const DEFAULT_ELEMENT_LIMIT: usize = 400;
/// Budget for one accessibility walk.
const WALK_TIMEOUT: Duration = Duration::from_secs(4);
/// Budget for one capture.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(4);
/// Budget for one element action or identity read.
const ACTION_TIMEOUT: Duration = Duration::from_secs(5);
/// Budget of the walk that reads prompt context (terminal line, selection).
const CONTEXT_WALK_TIMEOUT: Duration = Duration::from_millis(1500);

/// Snapshot bookkeeping shared by `observe` and `act`.
pub struct Snapshots {
    store: Mutex<SnapshotStore>,
    counter: AtomicU64,
    seed: [u8; 16],
}

impl Default for Snapshots {
    fn default() -> Self {
        let mut seed = [0u8; 16];
        // Only makes ids unguessable across daemon runs; a failure is harmless.
        let _ = getrandom::fill(&mut seed);
        Self {
            store: Mutex::new(SnapshotStore::default()),
            counter: AtomicU64::new(0),
            seed,
        }
    }
}

impl Snapshots {
    /// A fresh, unique snapshot id.
    pub fn next_id(&self) -> String {
        snapshot_id(&self.seed, self.counter.fetch_add(1, Ordering::Relaxed))
    }

    /// Stores `s` after pruning expired and stopped snapshots; returns the ids
    /// still alive (for the accessibility handle cache).
    pub fn insert(&self, s: StoredSnapshot, now_ms: u64, generation: u64) -> Vec<String> {
        let mut store = self.store.lock().expect("snapshot store poisoned");
        store.prune(now_ms, generation);
        store.insert(s);
        store.ids()
    }

    /// Runs `f` with the store locked.
    pub fn with<R>(&self, f: impl FnOnce(&SnapshotStore) -> R) -> R {
        f(&self.store.lock().expect("snapshot store poisoned"))
    }
}

/// Picks the window an observe targets from the current desktop.
/// `agent` is the focused (most recently focused) window on `agent_ws`.
pub fn pick_window(
    windows: &[WindowInfo],
    target: WindowTarget,
    agent_ws: &AgentWorkspace,
) -> Result<WindowInfo, ApiError> {
    let not_found = |msg: String| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, msg);
    match target {
        WindowTarget::Window(r) => windows
            .iter()
            .find(|w| w.id == r)
            .cloned()
            .ok_or_else(|| not_found(format!("{r} is not an open window; call op=windows"))),
        WindowTarget::Focused => windows
            .iter()
            .find(|w| w.focused)
            .cloned()
            .ok_or_else(|| not_found("no window has focus".into())),
        WindowTarget::Agent => windows
            .iter()
            .filter(|w| agent_ws.is(&w.workspace))
            .min_by_key(|w| w.focus_rank.unwrap_or(u32::MAX))
            .cloned()
            .ok_or_else(|| {
                not_found(format!(
                    "the agent workspace {agent_ws} is empty; `launch` an app or move a window there first"
                ))
            }),
    }
}

/// Refuses windows the policy never lets the agent see.
pub fn check_observable(w: &WindowInfo) -> Result<(), ApiError> {
    if is_denied_class(&w.class) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Denied,
            format!(
                "{} ({}) is a protected window (password manager, polkit, pinentry or keyring) and is never observed",
                w.id, w.class
            ),
        ));
    }
    Ok(())
}

/// Everything `observe` needs from the backends.
pub struct ObserveDeps<'a> {
    /// Window capture, if available.
    pub capture: Option<&'a dyn WindowCapture>,
    /// Accessibility, if available.
    pub a11y: Option<&'a dyn Accessibility>,
    /// Snapshot store.
    pub snapshots: &'a Snapshots,
}

/// Runs one observation of `window` (already picked and checked).
pub async fn observe(
    deps: ObserveDeps<'_>,
    req: &ObserveRequest,
    mut window: WindowInfo,
    monitor_scale: f64,
    generation: u64,
    now_ms: u64,
) -> Result<ObserveResponse, ApiError> {
    let id = deps.snapshots.next_id();
    let limit = req
        .element_limit
        .map_or(DEFAULT_ELEMENT_LIMIT, |l| l as usize);

    let capture = async {
        if !req.image {
            return Ok(None);
        }
        let cap = deps.capture.ok_or_else(|| {
            BackendError::Unavailable("window capture is not available (no Wayland session)".into())
        })?;
        let tid = window.toplevel_id.as_deref().ok_or_else(|| {
            BackendError::Unsupported(format!("{} has no toplevel id to capture", window.id))
        })?;
        cap.capture(tid, req.max_width).await.map(Some)
    };
    let walk = async {
        match (req.elements, deps.a11y) {
            (false, _) | (_, None) => Ok(None),
            (true, Some(a)) => a.walk(&id, &window, limit).await,
        }
    };
    let (frame, tree) = tokio::join!(capture, walk);
    let frame: Option<Frame> = frame?;
    let tree = match tree {
        Ok(t) => t,
        // A broken a11y bus must not cost the agent its screenshot.
        Err(e) if frame.is_some() => {
            tracing::warn!(error = %e, window = %window.id, "accessibility walk failed");
            None
        }
        Err(e) => return Err(e.into()),
    };
    window.a11y = tree.is_some();
    let ElementTree {
        mut elements,
        truncated,
    } = tree.unwrap_or_default();
    for e in &mut elements {
        e.mask_sensitive();
    }

    let image_map = frame
        .as_ref()
        .map(|f| ImageMap::new(window.geometry, monitor_scale, f.width, f.height))
        .transpose()
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                e.to_string(),
            )
        })?;
    let snapshot = Snapshot {
        id,
        window: window.id,
        generation,
        created_ms: now_ms,
        ttl_ms: DEFAULT_TTL_MS,
        image_map,
    };
    let alive = deps.snapshots.insert(
        StoredSnapshot {
            snapshot: snapshot.clone(),
            window: window.clone(),
            elements: elements.clone(),
        },
        now_ms,
        generation,
    );
    if let Some(a) = deps.a11y {
        a.retain(&|s| alive.iter().any(|k| k == s));
    }
    Ok(ObserveResponse {
        snapshot,
        window,
        image: frame.map(|f| ImagePayload {
            mime: "image/jpeg".into(),
            width: f.width,
            height: f.height,
            data_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                &f.jpeg,
            ),
        }),
        elements,
        truncated,
    })
}

// ------------------------------------------------------------------ Wayland

/// [`WindowCapture`] over `ext-image-copy-capture`; connects lazily and
/// reconnects when the compositor went away.
#[derive(Default)]
pub struct WaylandCapture {
    conn: Arc<Mutex<Option<Capturer>>>,
}

impl WaylandCapture {
    /// The shared capture connection (connects or reconnects as needed).
    pub fn capturer(&self) -> Result<Capturer, CaptureError> {
        Self::connection(&self.conn)
    }

    fn connection(conn: &Mutex<Option<Capturer>>) -> Result<Capturer, CaptureError> {
        let mut slot = conn.lock().expect("capturer poisoned");
        if let Some(c) = slot.as_ref().filter(|c| c.is_alive()) {
            return Ok(c.clone());
        }
        let c = Capturer::connect()?.with_timeout(CAPTURE_TIMEOUT);
        *slot = Some(c.clone());
        Ok(c)
    }
}

/// Maps a capture failure to a backend error.
pub fn capture_error(e: CaptureError) -> BackendError {
    match e {
        CaptureError::UnknownToplevel(_) => BackendError::Invalid(e.to_string()),
        CaptureError::Disconnected(_) | CaptureError::MissingGlobal(_) => {
            BackendError::Unavailable(e.to_string())
        }
        _ => BackendError::Compositor(e.to_string()),
    }
}

#[async_trait]
impl WindowCapture for WaylandCapture {
    async fn capture(&self, toplevel_id: &str, max_width: u32) -> Result<Frame, BackendError> {
        let conn = Arc::clone(&self.conn);
        let tid = toplevel_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let c = Self::connection(&conn).map_err(capture_error)?;
            let opts = CaptureOpts {
                max_width,
                ..CaptureOpts::default()
            };
            c.capture_toplevel(&tid, opts)
                .map(|img| Frame {
                    jpeg: img.jpeg,
                    width: img.width,
                    height: img.height,
                })
                .map_err(capture_error)
        })
        .await
        .map_err(|e| BackendError::Compositor(format!("capture task failed: {e}")))?
    }
}

// ------------------------------------------------------------------ AT-SPI

/// [`Accessibility`] over AT-SPI2; connects lazily and keeps each snapshot's
/// walk (its node handles) for `act`.
#[derive(Default)]
pub struct AtspiAccessibility {
    conn: tokio::sync::Mutex<Option<A11y>>,
    walks: Mutex<HashMap<String, Arc<Walk>>>,
}

impl AtspiAccessibility {
    async fn conn(&self) -> Result<A11y, BackendError> {
        let mut slot = self.conn.lock().await;
        if let Some(a) = slot.as_ref() {
            return Ok(a.clone());
        }
        let a = A11y::connect()
            .await
            .map_err(|e| BackendError::Unavailable(format!("accessibility bus: {e}")))?;
        *slot = Some(a.clone());
        Ok(a)
    }

    /// The walk stored for `snapshot` (used by `act`).
    pub fn walk_of(&self, snapshot: &str) -> Option<Arc<Walk>> {
        self.walks
            .lock()
            .expect("walks poisoned")
            .get(snapshot)
            .cloned()
    }

    /// The node behind `#N`, only through the snapshot's stored walk.
    fn node_of(&self, snapshot: &str, element: ElementRef) -> Result<Node, BackendError> {
        let walk = self.walk_of(snapshot).ok_or_else(|| {
            BackendError::NotFound(format!(
                "the accessibility handles of snapshot {snapshot} are gone"
            ))
        })?;
        walk.node(element)
            .cloned()
            .ok_or_else(|| BackendError::NotFound(format!("{element} has no accessibility handle")))
    }
}

/// Maps an AT-SPI failure: a missing interface is `Unsupported` (→
/// `needs_pilot`), a vanished object `NotFound`.
pub fn a11y_error(e: A11yError) -> BackendError {
    match e {
        A11yError::Unsupported { iface } => BackendError::Unsupported(iface.to_owned()),
        A11yError::Rejected { op } => {
            BackendError::Compositor(format!("the application refused {op}"))
        }
        e => {
            let m = e.to_string();
            if [
                "UnknownObject",
                "ServiceUnknown",
                "NameHasNoOwner",
                "no longer exists",
            ]
            .iter()
            .any(|k| m.contains(k))
            {
                BackendError::NotFound(format!("the element no longer exists ({m})"))
            } else {
                BackendError::Compositor(format!("accessibility: {m}"))
            }
        }
    }
}

fn action_kind(a: &ElementAction) -> ActionKind {
    match a {
        ElementAction::Press => ActionKind::Press,
        ElementAction::Toggle => ActionKind::Toggle,
        ElementAction::Focus => ActionKind::Focus,
        ElementAction::Scroll { .. } => ActionKind::Scroll,
        ElementAction::SetValue(_) => ActionKind::SetValue,
        ElementAction::SetText(_) | ElementAction::InsertText(_) => ActionKind::EditText,
        ElementAction::Select => ActionKind::Select,
    }
}

async fn timed<T>(f: impl Future<Output = backend_atspi::Result<T>>) -> Result<T, BackendError> {
    match tokio::time::timeout(ACTION_TIMEOUT, f).await {
        Ok(r) => r.map_err(a11y_error),
        Err(_) => Err(BackendError::Compositor(
            "the application did not answer the accessibility call in time".into(),
        )),
    }
}

#[async_trait]
impl Accessibility for AtspiAccessibility {
    async fn enabled(&self) -> Option<bool> {
        self.conn().await.ok()?.is_enabled().await.ok()
    }

    async fn walk(
        &self,
        snapshot: &str,
        window: &WindowInfo,
        limit: usize,
    ) -> Result<Option<ElementTree>, BackendError> {
        let a = self.conn().await?;
        let hint = WindowHint {
            pid: window.pid,
            title: window.title.clone(),
            size: (window.geometry.w, window.geometry.h),
        };
        let a11y_err =
            |e: backend_atspi::A11yError| BackendError::Compositor(format!("accessibility: {e}"));
        let Some(m) = a.find_frame(&hint).await.map_err(a11y_err)? else {
            return Ok(None);
        };
        let ctx = WindowCtx {
            address: window.address.clone(),
            pid: window.pid,
            at: (window.geometry.x, window.geometry.y),
        };
        let walk = a
            .walk(
                &m.frame,
                &ctx,
                &WalkOpts::default().with_timeout(WALK_TIMEOUT),
            )
            .await
            .map_err(a11y_err)?;
        let mut elements = walk.elements.clone();
        let truncated = walk.truncated || elements.len() > limit;
        elements.truncate(limit);
        self.walks
            .lock()
            .expect("walks poisoned")
            .insert(snapshot.to_owned(), Arc::new(walk));
        Ok(Some(ElementTree {
            elements,
            truncated,
        }))
    }

    fn retain(&self, keep: &(dyn Fn(&str) -> bool + Sync)) {
        self.walks
            .lock()
            .expect("walks poisoned")
            .retain(|k, _| keep(k));
    }

    async fn identity(
        &self,
        snapshot: &str,
        element: ElementRef,
        window: &WindowInfo,
    ) -> Result<ElementIdentity, BackendError> {
        let node = self.node_of(snapshot, element)?;
        let a = self.conn().await?;
        let ctx = WindowCtx {
            address: window.address.clone(),
            pid: window.pid,
            at: (window.geometry.x, window.geometry.y),
        };
        timed(a.identity(&node, &ctx)).await
    }

    fn check_action(
        &self,
        snapshot: &str,
        element: ElementRef,
        action: &ElementAction,
    ) -> Result<(), BackendError> {
        let node = self.node_of(snapshot, element)?;
        match node.missing_interface(action_kind(action)) {
            Some(iface) => Err(BackendError::Unsupported(iface.to_owned())),
            None => Ok(()),
        }
    }

    async fn perform(
        &self,
        snapshot: &str,
        element: ElementRef,
        action: &ElementAction,
    ) -> Result<String, BackendError> {
        let node = self.node_of(snapshot, element)?;
        let a = self.conn().await?;
        Ok(match action {
            ElementAction::Press => format!("action {:?}", timed(a.press(&node)).await?),
            ElementAction::Toggle => format!("action {:?}", timed(a.toggle(&node)).await?),
            ElementAction::Focus => {
                timed(a.focus(&node)).await?;
                "Component.GrabFocus, inside the app".into()
            }
            ElementAction::Select => {
                timed(a.select(&node)).await?;
                "Selection.SelectChild".into()
            }
            ElementAction::SetValue(v) => {
                timed(a.set_value(&node, *v)).await?;
                format!("Value = {v}")
            }
            ElementAction::Scroll { .. } => {
                timed(a.scroll_to(&node)).await?;
                "Component.ScrollTo: scrolled into view; direction and count need pilot input"
                    .into()
            }
            ElementAction::SetText(t) => {
                timed(a.set_text(&node, t)).await?;
                format!("EditableText.SetTextContents, {} chars", t.chars().count())
            }
            ElementAction::InsertText(t) => {
                timed(a.insert_text(&node, t)).await?;
                format!("EditableText.InsertText, {} chars", t.chars().count())
            }
        })
    }

    async fn focused_line(&self, window: &WindowInfo) -> Result<Option<String>, BackendError> {
        let Some((a, walk)) = self.context_walk(window).await? else {
            return Ok(None);
        };
        timed(a.focused_line(&walk)).await
    }

    async fn selected_names(
        &self,
        window: &WindowInfo,
        max: usize,
    ) -> Result<Option<Vec<String>>, BackendError> {
        let Some((a, walk)) = self.context_walk(window).await? else {
            return Ok(None);
        };
        timed(a.selected_names(&walk, max)).await
    }
}

impl AtspiAccessibility {
    /// A short, unstored walk of `window` (structural nodes included, so
    /// views without a name are seen) for prompt context; `None` when the
    /// window has no accessible frame.
    async fn context_walk(
        &self,
        window: &WindowInfo,
    ) -> Result<Option<(A11y, Walk)>, BackendError> {
        let a = self.conn().await?;
        let hint = WindowHint {
            pid: window.pid,
            title: window.title.clone(),
            size: (window.geometry.w, window.geometry.h),
        };
        let err =
            |e: backend_atspi::A11yError| BackendError::Compositor(format!("accessibility: {e}"));
        let Some(m) = a.find_frame(&hint).await.map_err(err)? else {
            return Ok(None);
        };
        let ctx = WindowCtx {
            address: window.address.clone(),
            pid: window.pid,
            at: (window.geometry.x, window.geometry.y),
        };
        let opts = WalkOpts {
            skip_structural: false,
            max_nodes: 2000,
            ..WalkOpts::default()
        }
        .with_timeout(CONTEXT_WALK_TIMEOUT);
        let walk = a.walk(&m.frame, &ctx, &opts).await.map_err(err)?;
        Ok(Some((a, walk)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::{Rect, WindowRef};

    fn win(n: u32, ws: &str, class: &str, rank: Option<u32>, focused: bool) -> WindowInfo {
        WindowInfo {
            id: WindowRef::new(n).unwrap(),
            address: format!("0x{n}"),
            pid: n,
            class: class.into(),
            title: format!("t{n}"),
            workspace: ws.into(),
            monitor: "m".into(),
            geometry: Rect::new(0, 0, 100, 100),
            focused,
            a11y: false,
            toplevel_id: Some(n.to_string()),
            focus_rank: rank,
        }
    }

    #[test]
    fn agent_target_is_most_recently_focused_agent_window() {
        let agent = AgentWorkspace::default();
        let ws = [
            win(1, "4", "foot", Some(0), true),
            win(2, "gents", "a", Some(5), false),
            win(3, "gents", "b", Some(2), false),
            win(4, "special:gents", "old", Some(1), false),
        ];
        assert_eq!(
            pick_window(&ws, WindowTarget::Agent, &agent).unwrap().id,
            WindowRef::new(3).unwrap()
        );
        assert_eq!(
            pick_window(&ws, WindowTarget::Focused, &agent).unwrap().id,
            WindowRef::new(1).unwrap()
        );
        let w2 = WindowTarget::Window(WindowRef::new(2).unwrap());
        assert_eq!(pick_window(&ws, w2, &agent).unwrap().class, "a");
        let e = pick_window(&ws[..1], WindowTarget::Agent, &agent).unwrap_err();
        assert!(
            format!("{e:?}").contains("agent workspace gents is empty"),
            "{e:?}"
        );
        assert!(
            pick_window(
                &ws,
                WindowTarget::Window(WindowRef::new(9).unwrap()),
                &agent
            )
            .is_err()
        );
        // The hidden special workspace when configured.
        let special: AgentWorkspace = "special:gents".parse().unwrap();
        assert_eq!(
            pick_window(&ws, WindowTarget::Agent, &special)
                .unwrap()
                .class,
            "old"
        );
    }

    #[test]
    fn password_managers_are_never_observed() {
        assert!(check_observable(&win(1, "4", "1Password", None, false)).is_err());
        assert!(check_observable(&win(1, "4", "org.keepassxc.KeePassXC", None, false)).is_err());
        assert!(check_observable(&win(1, "4", "org.gnome.Papers", None, false)).is_ok());
    }

    struct FakeCap;
    #[async_trait]
    impl WindowCapture for FakeCap {
        async fn capture(&self, tid: &str, max_width: u32) -> Result<Frame, BackendError> {
            assert_eq!(tid, "2");
            Ok(Frame {
                jpeg: vec![1, 2, 3],
                width: max_width.min(160),
                height: 160,
            })
        }
    }
    struct FakeA11y(Mutex<Vec<String>>);
    #[async_trait]
    impl Accessibility for FakeA11y {
        async fn enabled(&self) -> Option<bool> {
            Some(true)
        }
        async fn walk(
            &self,
            s: &str,
            _: &WindowInfo,
            limit: usize,
        ) -> Result<Option<ElementTree>, BackendError> {
            self.0.lock().unwrap().push(s.to_owned());
            let e = |n: u32, role: &str, name: &str| desktop_core::protocol::Element {
                id: desktop_core::ElementRef::new(n).unwrap(),
                role: role.into(),
                name: name.into(),
                value: Some("hunter2".into()),
                states: vec![],
                bounds: Rect::new(1, 1, 10, 10),
                actions: vec!["press".into()],
            };
            let mut elements = vec![
                e(1, "push button", "Open"),
                e(2, "password text", "Password"),
            ];
            let truncated = elements.len() > limit;
            elements.truncate(limit);
            Ok(Some(ElementTree {
                elements,
                truncated,
            }))
        }
        fn retain(&self, keep: &(dyn Fn(&str) -> bool + Sync)) {
            self.0.lock().unwrap().retain(|s| keep(s));
        }
    }

    #[tokio::test]
    async fn observe_builds_snapshot_masks_and_maps() {
        let snaps = Snapshots::default();
        let a11y = FakeA11y(Mutex::new(vec![]));
        let req = ObserveRequest {
            max_width: 1280,
            ..ObserveRequest::default()
        };
        let w = win(2, "gents", "org.gnome.Papers", Some(0), false);
        let deps = ObserveDeps {
            capture: Some(&FakeCap),
            a11y: Some(&a11y),
            snapshots: &snaps,
        };
        let r = observe(deps, &req, w, 1.6, 0, 1_000).await.unwrap();
        assert!(r.window.a11y);
        assert_eq!(r.image.as_ref().unwrap().data_base64, "AQID");
        assert!(r.snapshot.image_map.is_some());
        assert_eq!(r.elements.len(), 2);
        assert_ne!(
            r.elements[1].value.as_deref(),
            Some("hunter2"),
            "password value masked"
        );
        let stored = snaps.with(|s| s.get(&r.snapshot.id, 1_001, 0).map(|s| s.elements.len()));
        assert_eq!(stored, Ok(2));
        assert_eq!(
            a11y.0.lock().unwrap().as_slice(),
            std::slice::from_ref(&r.snapshot.id)
        );
        // A stop (generation 1) invalidates it.
        assert!(snaps.with(|s| s.get(&r.snapshot.id, 1_001, 1).is_err()));
    }

    #[tokio::test]
    async fn observe_without_backends_still_answers_elements_off() {
        let snaps = Snapshots::default();
        let req = ObserveRequest {
            image: false,
            elements: false,
            ..ObserveRequest::default()
        };
        let w = win(2, "gents", "x", None, false);
        let deps = ObserveDeps {
            capture: None,
            a11y: None,
            snapshots: &snaps,
        };
        let r = observe(deps, &req, w, 1.0, 0, 1).await.unwrap();
        assert!(r.image.is_none() && r.elements.is_empty() && !r.window.a11y);
        let req = ObserveRequest {
            elements: false,
            ..ObserveRequest::default()
        };
        let deps = ObserveDeps {
            capture: None,
            a11y: None,
            snapshots: &snaps,
        };
        let w = win(2, "gents", "x", None, false);
        assert!(
            observe(deps, &req, w, 1.0, 0, 1).await.is_err(),
            "image asked but no capture"
        );
    }
}
