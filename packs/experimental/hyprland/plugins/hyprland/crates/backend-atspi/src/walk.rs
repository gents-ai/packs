//! Bounded, moderately parallel walk of one frame's accessible tree.
//!
//! # Algorithm
//!
//! 1. **Fetch** (parallel). Each node costs two D-Bus round-trip *stages*:
//!    stage 1 fetches role, name, states and interfaces concurrently; stage 2
//!    fetches extents (`Component`), action names (`Action`), a value
//!    (`Value`, or `Text` for editable fields) and the child list concurrently.
//!    Siblings are fetched concurrently, bounded by a semaphore
//!    ([`WalkOpts::concurrency`] nodes in flight), so latency is roughly
//!    `depth × 2 RTT` instead of `nodes × 8 RTT`.
//! 2. **Budgets.** [`WalkOpts::max_nodes`] caps fetched nodes,
//!    [`WalkOpts::max_depth`] caps depth and [`WalkOpts::deadline`] stops
//!    starting new fetches; hitting any of them sets [`Walk::truncated`].
//!    With `only_showing`, a node without the `showing` state is skipped with
//!    its subtree, and zero-size nodes are left out of the table (their
//!    children are still visited: toolkits nest real widgets in 0×0 wrappers).
//! 3. **Number** (sequential). The fetched tree is numbered `#1..#N` in
//!    pre-order, so ids are deterministic for a given tree regardless of the
//!    fetch order. Structural nodes without a name, value or verb are left out
//!    when [`WalkOpts::skip_structural`] is set (the frame itself is always `#1`).
//!
//! Bounds are desktop coordinates: the caller's window `at` (from Hyprland)
//! plus `CoordType::Window` extents. Values of password fields are never read
//! and sensitive values are masked with desktop-core's rules.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::action::ActionProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::text::TextProxy;
use atspi::proxy::value::ValueProxy;
use atspi::{CoordType, Interface, InterfaceSet, Role, State, StateSet};
use desktop_core::protocol::{Element, ElementRef};
use futures_util::future::{BoxFuture, FutureExt, join_all};
use tokio::sync::Semaphore;

use crate::model::{self, NodeRef};
use crate::{A11y, A11yError, Result};

/// The compositor window a walk belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowCtx {
    /// Compositor address (Hyprland `0x…`).
    pub address: String,
    /// Owning process.
    pub pid: u32,
    /// Window position in desktop coordinates (Hyprland `at`).
    pub at: (i32, i32),
}

/// Walk budgets and filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkOpts {
    /// Maximum nodes fetched (not only listed).
    pub max_nodes: usize,
    /// Maximum depth below the frame.
    pub max_depth: usize,
    /// No new fetch starts after this instant.
    pub deadline: Option<Instant>,
    /// Skip non-`showing` subtrees and zero-size nodes.
    pub only_showing: bool,
    /// Leave out nodes with no name, value or verb.
    pub skip_structural: bool,
    /// Nodes fetched concurrently.
    pub concurrency: usize,
}

impl Default for WalkOpts {
    fn default() -> Self {
        Self {
            max_nodes: 4000,
            max_depth: 64,
            deadline: None,
            only_showing: true,
            skip_structural: true,
            concurrency: 16,
        }
    }
}

impl WalkOpts {
    /// Sets the deadline to `now + timeout`.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.deadline = Some(Instant::now() + timeout);
        self
    }
}

/// What actions need to resolve an element later.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Element id.
    pub id: ElementRef,
    /// The accessible.
    pub obj: NodeRef,
    /// Its parent (for `select`), when known.
    pub parent: Option<NodeRef>,
    /// Index among the parent's children.
    pub index_in_parent: Option<i32>,
    /// Role name at walk time.
    pub role: String,
    /// Name at walk time.
    pub name: String,
    /// Raw AT-SPI action names, in index order.
    pub raw_actions: Vec<String>,
    /// Interfaces at walk time.
    pub interfaces: InterfaceSet,
    /// Divisor applied to this node's extents (1.0, or the detected device-pixel
    /// scale inside Chromium web documents; see [`model::device_pixel_scale`]).
    pub coord_scale: f64,
}

/// Walk timings and counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WalkStats {
    /// Nodes fetched.
    pub visited: usize,
    /// Nodes listed.
    pub listed: usize,
    /// Nodes skipped as not showing (with their subtrees).
    pub hidden_subtrees: usize,
    /// Fetches that failed (object vanished mid-walk).
    pub errors: usize,
    /// Deepest level reached.
    pub max_depth: usize,
    /// Time spent fetching.
    pub fetch: Duration,
    /// Total time.
    pub total: Duration,
}

/// Result of a walk.
#[derive(Debug, Clone, PartialEq)]
pub struct Walk {
    /// Element table, `#1..#N` in pre-order.
    pub elements: Vec<Element>,
    /// A budget or the deadline cut the walk short.
    pub truncated: bool,
    /// Counters and timings.
    pub stats: WalkStats,
    nodes: HashMap<ElementRef, Node>,
}

impl Walk {
    /// Resolves `#N` for an action.
    pub fn node(&self, id: ElementRef) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// All resolvable nodes.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// First element with this role and name, e.g. for tests and examples.
    pub fn find(&self, role: &str, name: &str) -> Option<&Element> {
        self.elements
            .iter()
            .find(|e| e.role == role && e.name == name)
    }
}

struct Raw {
    obj: NodeRef,
    index: i32,
    role: Role,
    name: String,
    states: StateSet,
    ifaces: InterfaceSet,
    extents: Option<(i32, i32, i32, i32)>,
    actions: Vec<String>,
    value: Option<String>,
    children: Vec<Raw>,
}

struct Ctx<'a> {
    a11y: &'a A11y,
    opts: WalkOpts,
    sem: Semaphore,
    fetched: AtomicUsize,
    truncated: AtomicUsize,
    hidden: AtomicUsize,
    errors: AtomicUsize,
    max_depth: AtomicUsize,
}

impl Ctx<'_> {
    fn over_budget(&self, depth: usize) -> bool {
        let late = self.opts.deadline.is_some_and(|d| Instant::now() >= d);
        if late
            || depth > self.opts.max_depth
            || self.fetched.fetch_add(1, Ordering::Relaxed) >= self.opts.max_nodes
        {
            self.truncated.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }
}

async fn fetch_value(
    a: &A11y,
    obj: &NodeRef,
    role: Role,
    states: StateSet,
    ifaces: InterfaceSet,
) -> Option<String> {
    if model::must_mask_without_reading(role) {
        return Some(model::mask());
    }
    if model::wants_text_value(role, states, ifaces) {
        let text = a.proxy::<TextProxy<'static>>(obj).await.ok()?;
        let n = text.character_count().await.ok()?;
        if n <= 0 {
            return Some(String::new());
        }
        let mut s = text.get_text(0, n.min(model::MAX_VALUE_CHARS)).await.ok()?;
        if n > model::MAX_VALUE_CHARS {
            s.push('…');
        }
        return Some(s);
    }
    if ifaces.contains(Interface::Value) {
        let v = a.proxy::<ValueProxy<'static>>(obj).await.ok()?;
        return v.current_value().await.ok().map(model::format_number);
    }
    None
}

/// Action names; Chromium returns empty names from `GetActions`, so fall
/// back to per-index `GetName` when every name is empty.
pub(crate) async fn action_names(p: &ActionProxy<'static>) -> Vec<String> {
    let names: Vec<String> = p
        .get_actions()
        .await
        .map(|v| v.into_iter().map(|x| x.name).collect())
        .unwrap_or_default();
    if names.is_empty() || names.iter().any(|n| !n.is_empty()) {
        return names;
    }
    join_all((0..names.len()).map(|i| p.get_name(i32::try_from(i).unwrap_or(i32::MAX))))
        .await
        .into_iter()
        .map(Result::unwrap_or_default)
        .collect()
}

fn fetch<'a>(
    ctx: &'a Ctx<'a>,
    obj: NodeRef,
    index: i32,
    depth: usize,
) -> BoxFuture<'a, Option<Raw>> {
    async move {
        if ctx.over_budget(depth) {
            return None;
        }
        ctx.max_depth.fetch_max(depth, Ordering::Relaxed);
        let permit = ctx.sem.acquire().await.ok()?;
        let a = ctx.a11y;
        let fail = || {
            ctx.errors.fetch_add(1, Ordering::Relaxed);
        };
        let Ok(acc) = a.proxy::<AccessibleProxy<'static>>(&obj).await else {
            fail();
            return None;
        };
        let (role, name, states, ifaces) = tokio::join!(
            acc.get_role(),
            acc.name(),
            acc.get_state(),
            acc.get_interfaces()
        );
        let (Ok(role), Ok(states)) = (role, states) else {
            fail();
            return None;
        };
        if ctx.opts.only_showing && depth > 0 && !states.contains(State::Showing) {
            ctx.hidden.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let name = name.unwrap_or_default();
        let ifaces = ifaces.unwrap_or_default();
        let extents = async {
            if !ifaces.contains(Interface::Component) {
                return None;
            }
            a.proxy::<ComponentProxy<'static>>(&obj)
                .await
                .ok()?
                .get_extents(CoordType::Window)
                .await
                .ok()
        };
        let actions = async {
            if !ifaces.contains(Interface::Action) {
                return Vec::new();
            }
            match a.proxy::<ActionProxy<'static>>(&obj).await {
                Ok(p) => action_names(&p).await,
                Err(_) => Vec::new(),
            }
        };
        let value = fetch_value(a, &obj, role, states, ifaces);
        let kids = async {
            if depth >= ctx.opts.max_depth {
                return Vec::new();
            }
            acc.get_children()
                .await
                .map(|k| {
                    k.iter()
                        .filter_map(NodeRef::from_object)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let (extents, actions, value, kids) = tokio::join!(extents, actions, value, kids);
        drop(permit);
        if depth >= ctx.opts.max_depth && acc.child_count().await.is_ok_and(|n| n > 0) {
            ctx.truncated.fetch_add(1, Ordering::Relaxed);
        }
        let children = join_all(
            kids.into_iter()
                .enumerate()
                .map(|(i, k)| fetch(ctx, k, i32::try_from(i).unwrap_or(i32::MAX), depth + 1)),
        )
        .await
        .into_iter()
        .flatten()
        .collect();
        Some(Raw {
            obj,
            index,
            role,
            name,
            states,
            ifaces,
            extents,
            actions,
            value,
            children,
        })
    }
    .boxed()
}

struct Numbering<'a> {
    window: &'a WindowCtx,
    opts: WalkOpts,
    elements: Vec<Element>,
    nodes: HashMap<ElementRef, Node>,
    full: bool,
}

impl Numbering<'_> {
    fn visit(&mut self, raw: Raw, parent: Option<&ParentInfo<'_>>) {
        let parent_selectable = parent.is_some_and(|p| p.ifaces.contains(Interface::Selection));
        let verbs = model::verbs(
            raw.role,
            raw.states,
            raw.ifaces,
            &raw.actions,
            parent_selectable,
        );
        let extents = raw.extents.unwrap_or_default();
        let scale = match parent {
            Some(p) if p.scale == 1.0 => {
                model::device_pixel_scale(raw.role, extents, p.extents).unwrap_or(1.0)
            }
            Some(p) => p.scale,
            None => 1.0,
        };
        let bounds = model::compose_bounds_scaled(self.window.at, extents, scale);
        let zero = bounds.w == 0 || bounds.h == 0;
        let is_root = parent.is_none();
        let listed = is_root
            || (!(self.opts.only_showing && zero)
                && (!self.opts.skip_structural
                    || model::is_interesting(&raw.name, raw.value.as_deref(), &verbs)));
        if listed {
            match ElementRef::new(u32::try_from(self.elements.len() + 1).unwrap_or(u32::MAX)) {
                Some(id) => {
                    let role = model::role_name(raw.role);
                    let mut el = Element {
                        id,
                        role: role.clone(),
                        name: raw.name.clone(),
                        value: raw.value.clone(),
                        states: model::state_names(raw.states),
                        bounds,
                        actions: verbs,
                    };
                    el.mask_sensitive();
                    self.elements.push(el);
                    self.nodes.insert(
                        id,
                        Node {
                            id,
                            obj: raw.obj.clone(),
                            parent: parent.map(|p| p.obj.clone()),
                            index_in_parent: parent.map(|_| raw.index),
                            role,
                            name: raw.name.clone(),
                            raw_actions: raw.actions.clone(),
                            interfaces: raw.ifaces,
                            coord_scale: scale,
                        },
                    );
                }
                None => self.full = true,
            }
        }
        // Children compare against this node's raw extents in its own unit
        // system, so detection keys off the logical container.
        let me = ParentInfo {
            obj: &raw.obj,
            ifaces: raw.ifaces,
            extents,
            scale,
        };
        for child in raw.children {
            self.visit(child, Some(&me));
        }
    }
}

struct ParentInfo<'a> {
    obj: &'a NodeRef,
    ifaces: InterfaceSet,
    extents: (i32, i32, i32, i32),
    scale: f64,
}

impl A11y {
    /// Walks `frame` (see the module docs). `window.at` anchors the bounds.
    pub async fn walk(&self, frame: &NodeRef, window: &WindowCtx, opts: &WalkOpts) -> Result<Walk> {
        let t0 = Instant::now();
        let ctx = Ctx {
            a11y: self,
            opts: *opts,
            sem: Semaphore::new(opts.concurrency.max(1)),
            fetched: AtomicUsize::new(0),
            truncated: AtomicUsize::new(0),
            hidden: AtomicUsize::new(0),
            errors: AtomicUsize::new(0),
            max_depth: AtomicUsize::new(0),
        };
        let root = fetch(&ctx, frame.clone(), 0, 0)
            .await
            .ok_or_else(|| A11yError::FrameUnavailable(frame.to_string()))?;
        let fetch_time = t0.elapsed();
        let mut num = Numbering {
            window,
            opts: *opts,
            elements: Vec::new(),
            nodes: HashMap::new(),
            full: false,
        };
        num.visit(root, None);
        let visited = ctx.fetched.load(Ordering::Relaxed).min(opts.max_nodes);
        let truncated = ctx.truncated.load(Ordering::Relaxed) > 0 || num.full;
        Ok(Walk {
            stats: WalkStats {
                visited,
                listed: num.elements.len(),
                hidden_subtrees: ctx.hidden.load(Ordering::Relaxed),
                errors: ctx.errors.load(Ordering::Relaxed),
                max_depth: ctx.max_depth.load(Ordering::Relaxed),
                fetch: fetch_time,
                total: t0.elapsed(),
            },
            elements: num.elements,
            truncated,
            nodes: num.nodes,
        })
    }
}
