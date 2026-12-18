//! Per-call snapshots, TTL, the stop latch and target re-verification (design §5, §6.1–2).
//!
//! Each `observe` produces its own snapshot, so another session's observe
//! never invalidates yours. `#N` resolves only within its snapshot. The stop
//! latch is a generation counter: `stop` bumps it, a snapshot taken under an
//! older generation is rejected, and an `act` checks before every step that the
//! generation it started under is still current, so work that began before a
//! stop cannot run after it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::coords::Rect;
use crate::protocol::{Element, ElementRef, Snapshot, WindowInfo};

/// Default snapshot lifetime.
pub const DEFAULT_TTL_MS: u64 = 300_000;
/// Longest snapshot lifetime.
pub const MAX_TTL_MS: u64 = 900_000;
/// Snapshots kept per daemon before the oldest is evicted.
pub const MAX_SNAPSHOTS: usize = 64;
/// Allowed drift of element bounds between snapshot and action, in pixels.
pub const BOUNDS_TOLERANCE_PX: u32 = 2;

/// Monotonic stop generation shared between `stop` and running `act` calls.
#[derive(Debug, Default)]
pub struct StopLatch(AtomicU64);

impl StopLatch {
    /// A latch at generation 0.
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// Current generation.
    pub fn current(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    /// Bumps the generation and returns the new value.
    pub fn stop(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Generation an `act` call runs under; check it with [`Self::still_current`].
    pub fn begin(&self) -> u64 {
        self.current()
    }

    /// Fails once `stop` was called after `started`.
    pub fn still_current(&self, started: u64) -> Result<(), SnapshotError> {
        let current = self.current();
        if current == started {
            Ok(())
        } else {
            Err(SnapshotError::Stopped {
                generation: started,
                current,
            })
        }
    }
}

/// Why a snapshot or element cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SnapshotError {
    /// No snapshot with this id (never existed or evicted).
    #[error("unknown snapshot {0:?}; call observe again")]
    Unknown(String),
    /// The snapshot outlived its TTL.
    #[error("snapshot {0:?} expired; call observe again")]
    Expired(String),
    /// `stop` was called after the snapshot or act began.
    #[error(
        "stopped: generation {generation} is older than the current {current}; call observe again"
    )]
    Stopped {
        /// Generation of the snapshot or act.
        generation: u64,
        /// Current generation.
        current: u64,
    },
    /// The element is not part of the snapshot.
    #[error("{element} is not in snapshot {snapshot:?}")]
    UnknownElement {
        /// Snapshot id.
        snapshot: String,
        /// Element reference.
        element: ElementRef,
    },
}

/// Derives an opaque snapshot id (`s_` + 16 hex chars) from a per-daemon random
/// seed and a counter, so ids are unique and not guessable across sessions.
pub fn snapshot_id(seed: &[u8], counter: u64) -> String {
    let digest = Sha256::new()
        .chain_update(seed)
        .chain_update(counter.to_be_bytes())
        .finalize();
    let mut id = String::with_capacity(18);
    id.push_str("s_");
    for b in &digest[..8] {
        id.push_str(&format!("{b:02x}"));
    }
    id
}

impl Snapshot {
    /// True when `now_ms` is at or past `created_ms + ttl_ms`.
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.created_ms.saturating_add(self.ttl_ms)
    }

    /// Checks TTL and the stop latch.
    pub fn check(&self, now_ms: u64, current_generation: u64) -> Result<(), SnapshotError> {
        if self.generation < current_generation {
            return Err(SnapshotError::Stopped {
                generation: self.generation,
                current: current_generation,
            });
        }
        if self.is_expired(now_ms) {
            return Err(SnapshotError::Expired(self.id.clone()));
        }
        Ok(())
    }
}

/// What a step re-verifies against the live desktop before acting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementIdentity {
    /// Compositor window address.
    pub window_address: String,
    /// Owning process.
    pub pid: u32,
    /// Role.
    pub role: String,
    /// Name.
    pub name: String,
    /// Bounds in desktop pixels.
    pub bounds: Rect,
    /// Whether the element has keyboard focus (AT-SPI `focused`). Not part
    /// of [`verify_target`]; pilot checks it after `grab_focus`.
    pub focused: bool,
}

impl ElementIdentity {
    /// Identity of `element` inside `window`.
    pub fn new(window: &WindowInfo, element: &Element) -> Self {
        Self {
            window_address: window.address.clone(),
            pid: window.pid,
            role: element.role.clone(),
            name: element.name.clone(),
            bounds: element.bounds,
            focused: element.states.iter().any(|s| s == "focused"),
        }
    }
}

/// How a live target differs from its snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Mismatch {
    /// Different window.
    #[error("target changed: window {expected} is now {found}; re-observe")]
    Window {
        /// Snapshot value.
        expected: String,
        /// Live value.
        found: String,
    },
    /// Different process.
    #[error("target changed: pid {expected} is now {found}; re-observe")]
    Pid {
        /// Snapshot value.
        expected: u32,
        /// Live value.
        found: u32,
    },
    /// Different role.
    #[error("target changed: role {expected:?} is now {found:?}; re-observe")]
    Role {
        /// Snapshot value.
        expected: String,
        /// Live value.
        found: String,
    },
    /// Different name.
    #[error("target changed: name {expected:?} is now {found:?}; re-observe")]
    Name {
        /// Snapshot value.
        expected: String,
        /// Live value.
        found: String,
    },
    /// Moved or resized by more than [`BOUNDS_TOLERANCE_PX`].
    #[error("target changed: bounds {expected} are now {found}; re-observe")]
    Bounds {
        /// Snapshot value.
        expected: Rect,
        /// Live value.
        found: Rect,
    },
}

/// Re-verifies a target: window address, pid, role and name must match exactly
/// (names ignoring surrounding whitespace); bounds within [`BOUNDS_TOLERANCE_PX`].
pub fn verify_target(snapshot: &ElementIdentity, live: &ElementIdentity) -> Result<(), Mismatch> {
    if snapshot.window_address != live.window_address {
        return Err(Mismatch::Window {
            expected: snapshot.window_address.clone(),
            found: live.window_address.clone(),
        });
    }
    if snapshot.pid != live.pid {
        return Err(Mismatch::Pid {
            expected: snapshot.pid,
            found: live.pid,
        });
    }
    if snapshot.role != live.role {
        return Err(Mismatch::Role {
            expected: snapshot.role.clone(),
            found: live.role.clone(),
        });
    }
    if snapshot.name.trim() != live.name.trim() {
        return Err(Mismatch::Name {
            expected: snapshot.name.clone(),
            found: live.name.clone(),
        });
    }
    if !snapshot.bounds.approx_eq(&live.bounds, BOUNDS_TOLERANCE_PX) {
        return Err(Mismatch::Bounds {
            expected: snapshot.bounds,
            found: live.bounds,
        });
    }
    Ok(())
}

/// A snapshot with the data needed to resolve and re-verify its references.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSnapshot {
    /// The public snapshot.
    pub snapshot: Snapshot,
    /// The window at capture time.
    pub window: WindowInfo,
    /// Elements at capture time.
    pub elements: Vec<Element>,
}

impl StoredSnapshot {
    /// The element `#N`, if part of this snapshot.
    pub fn element(&self, id: ElementRef) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// Identity of `#N` for [`verify_target`].
    pub fn identity(&self, id: ElementRef) -> Option<ElementIdentity> {
        self.element(id)
            .map(|e| ElementIdentity::new(&self.window, e))
    }
}

/// Bounded in-memory snapshot store. Time and generation are passed in.
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    entries: BTreeMap<String, StoredSnapshot>,
    capacity: usize,
}

impl Default for SnapshotStore {
    fn default() -> Self {
        Self::new(MAX_SNAPSHOTS)
    }
}

impl SnapshotStore {
    /// A store keeping at most `capacity` (≥ 1) snapshots.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            capacity: capacity.max(1),
        }
    }

    /// Number of stored snapshots.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Ids of the stored snapshots.
    pub fn ids(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// Stores a snapshot, evicting the oldest ones beyond capacity.
    pub fn insert(&mut self, stored: StoredSnapshot) {
        self.entries.insert(stored.snapshot.id.clone(), stored);
        while self.entries.len() > self.capacity {
            let oldest = self
                .entries
                .values()
                .min_by_key(|s| (s.snapshot.created_ms, s.snapshot.generation))
                .map(|s| s.snapshot.id.clone());
            match oldest {
                Some(id) => self.entries.remove(&id),
                None => break,
            };
        }
    }

    /// Drops expired snapshots and those older than `current_generation`.
    pub fn prune(&mut self, now_ms: u64, current_generation: u64) {
        self.entries
            .retain(|_, s| s.snapshot.check(now_ms, current_generation).is_ok());
    }

    /// A usable snapshot: known, not expired, not older than the latest stop.
    pub fn get(
        &self,
        id: &str,
        now_ms: u64,
        current_generation: u64,
    ) -> Result<&StoredSnapshot, SnapshotError> {
        let s = self
            .entries
            .get(id)
            .ok_or_else(|| SnapshotError::Unknown(id.to_owned()))?;
        s.snapshot.check(now_ms, current_generation)?;
        Ok(s)
    }

    /// Resolves `#N` within snapshot `id` only.
    pub fn resolve(
        &self,
        id: &str,
        element: ElementRef,
        now_ms: u64,
        current_generation: u64,
    ) -> Result<(&StoredSnapshot, &Element), SnapshotError> {
        let s = self.get(id, now_ms, current_generation)?;
        let e = s
            .element(element)
            .ok_or_else(|| SnapshotError::UnknownElement {
                snapshot: id.to_owned(),
                element,
            })?;
        Ok((s, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::WindowRef;
    use proptest::prelude::*;

    fn window(address: &str) -> WindowInfo {
        WindowInfo {
            id: WindowRef::new(1).unwrap(),
            address: address.into(),
            pid: 42,
            class: "firefox".into(),
            title: "t".into(),
            workspace: "special:gents".into(),
            monitor: "eDP-1".into(),
            geometry: Rect::new(0, 0, 800, 600),
            focused: false,
            a11y: true,
            toplevel_id: None,
            focus_rank: None,
        }
    }

    fn element(n: u32, name: &str) -> Element {
        Element {
            id: ElementRef::new(n).unwrap(),
            role: "push button".into(),
            name: name.into(),
            value: None,
            states: vec![],
            bounds: Rect::new(10, 10, 50, 20),
            actions: vec!["press".into()],
        }
    }

    fn stored(
        id: &str,
        generation: u64,
        created_ms: u64,
        elements: Vec<Element>,
    ) -> StoredSnapshot {
        StoredSnapshot {
            snapshot: Snapshot {
                id: id.into(),
                window: WindowRef::new(1).unwrap(),
                generation,
                created_ms,
                ttl_ms: DEFAULT_TTL_MS,
                image_map: None,
            },
            window: window("0xabc"),
            elements,
        }
    }

    fn el(n: u32) -> ElementRef {
        ElementRef::new(n).unwrap()
    }

    #[test]
    fn ids_are_stable_unique_and_opaque() {
        let a = snapshot_id(b"seed", 1);
        assert_eq!(a, snapshot_id(b"seed", 1));
        assert_ne!(a, snapshot_id(b"seed", 2));
        assert_ne!(a, snapshot_id(b"other", 1));
        assert_eq!(a.len(), 18);
        assert!(a.starts_with("s_") && a[2..].bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn resolves_only_within_its_snapshot() {
        let mut store = SnapshotStore::default();
        store.insert(stored("s_a", 0, 1_000, vec![element(1, "Send")]));
        store.insert(stored("s_b", 0, 1_000, vec![element(2, "Open")]));
        let (_, e) = store.resolve("s_a", el(1), 1_000, 0).unwrap();
        assert_eq!(e.name, "Send");
        assert_eq!(
            store.resolve("s_a", el(2), 1_000, 0).unwrap_err(),
            SnapshotError::UnknownElement {
                snapshot: "s_a".into(),
                element: el(2)
            }
        );
        assert_eq!(
            store.resolve("s_x", el(1), 1_000, 0).unwrap_err(),
            SnapshotError::Unknown("s_x".into())
        );
    }

    #[test]
    fn ttl_expiry() {
        let mut store = SnapshotStore::default();
        store.insert(stored("s_a", 0, 1_000, vec![]));
        assert!(store.get("s_a", 1_000 + DEFAULT_TTL_MS - 1, 0).is_ok());
        assert_eq!(
            store.get("s_a", 1_000 + DEFAULT_TTL_MS, 0).unwrap_err(),
            SnapshotError::Expired("s_a".into())
        );
        store.prune(1_000 + DEFAULT_TTL_MS, 0);
        assert!(store.is_empty());
    }

    #[test]
    fn stop_latch_rejects_older_snapshots_and_running_acts() {
        let latch = StopLatch::new();
        let mut store = SnapshotStore::default();
        store.insert(stored("s_old", latch.current(), 0, vec![]));
        let act = latch.begin();
        assert!(latch.still_current(act).is_ok());
        assert_eq!(latch.stop(), 1);
        assert_eq!(
            latch.still_current(act).unwrap_err(),
            SnapshotError::Stopped {
                generation: 0,
                current: 1
            }
        );
        assert!(matches!(
            store.get("s_old", 0, latch.current()),
            Err(SnapshotError::Stopped { .. })
        ));
        store.insert(stored("s_new", latch.current(), 0, vec![]));
        assert!(store.get("s_new", 0, latch.current()).is_ok());
        store.prune(0, latch.current());
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn capacity_evicts_oldest() {
        let mut store = SnapshotStore::new(2);
        store.insert(stored("s_1", 0, 1, vec![]));
        store.insert(stored("s_2", 0, 2, vec![]));
        store.insert(stored("s_3", 0, 3, vec![]));
        assert_eq!(store.len(), 2);
        assert!(store.get("s_1", 3, 0).is_err());
        assert!(store.get("s_3", 3, 0).is_ok());
    }

    #[test]
    fn verify_target_checks_everything() {
        let s = stored("s_a", 0, 0, vec![element(1, "Send")]);
        let snap = s.identity(el(1)).unwrap();
        assert!(s.identity(el(9)).is_none());
        assert_eq!(verify_target(&snap, &snap.clone()), Ok(()));
        let jitter = ElementIdentity {
            bounds: Rect::new(12, 8, 52, 18),
            name: " Send ".into(),
            ..snap.clone()
        };
        assert_eq!(verify_target(&snap, &jitter), Ok(()));
        let cases = [
            ElementIdentity {
                window_address: "0xdef".into(),
                ..snap.clone()
            },
            ElementIdentity {
                pid: 7,
                ..snap.clone()
            },
            ElementIdentity {
                role: "label".into(),
                ..snap.clone()
            },
            ElementIdentity {
                name: "Send all".into(),
                ..snap.clone()
            },
            ElementIdentity {
                bounds: Rect::new(13, 10, 50, 20),
                ..snap.clone()
            },
            ElementIdentity {
                bounds: Rect::new(10, 10, 50, 23),
                ..snap.clone()
            },
        ];
        let errs: Vec<Mismatch> = cases
            .iter()
            .map(|live| verify_target(&snap, live).unwrap_err())
            .collect();
        assert!(matches!(errs[0], Mismatch::Window { .. }));
        assert!(matches!(
            errs[1],
            Mismatch::Pid {
                expected: 42,
                found: 7
            }
        ));
        assert!(matches!(errs[2], Mismatch::Role { .. }));
        assert!(matches!(errs[3], Mismatch::Name { .. }));
        assert!(
            matches!(errs[4], Mismatch::Bounds { .. })
                && matches!(errs[5], Mismatch::Bounds { .. })
        );
        assert!(
            verify_target(&snap, &cases[3])
                .unwrap_err()
                .to_string()
                .contains("re-observe")
        );
    }

    #[derive(Debug, Clone)]
    enum Op {
        Observe,
        Stop,
        Act {
            snapshot: usize,
            steps: u8,
            stop_after: Option<u8>,
        },
    }

    proptest! {
        /// Model check: a snapshot is usable iff no stop happened after it was
        /// taken, and an act never runs a step after a stop that follows its start.
        #[test]
        fn stop_latch_ordering(ops in prop::collection::vec(prop_oneof![
            Just(Op::Observe),
            Just(Op::Stop),
            (0usize..16, 1u8..6, prop::option::of(0u8..6)).prop_map(|(snapshot, steps, stop_after)| Op::Act { snapshot, steps, stop_after }),
        ], 1..40)) {
            let latch = StopLatch::new();
            let mut store = SnapshotStore::new(1024);
            let mut stops = 0u64; // model
            let mut taken: Vec<(String, u64)> = Vec::new(); // (id, stops at creation)
            for op in ops {
                match op {
                    Op::Observe => {
                        let id = snapshot_id(b"t", taken.len() as u64);
                        store.insert(stored(&id, latch.current(), 0, vec![]));
                        taken.push((id, stops));
                    }
                    Op::Stop => {
                        stops += 1;
                        prop_assert_eq!(latch.stop(), stops);
                    }
                    Op::Act { snapshot, steps, stop_after } => {
                        if taken.is_empty() { continue; }
                        let (id, at) = &taken[snapshot % taken.len()];
                        let usable = store.get(id, 0, latch.current()).is_ok();
                        prop_assert_eq!(usable, *at == stops);
                        if !usable { continue; }
                        let started = latch.begin();
                        let mut ran = 0u8;
                        for step in 0..steps {
                            if stop_after == Some(step) { latch.stop(); stops += 1; }
                            if latch.still_current(started).is_err() { break; }
                            ran += 1;
                        }
                        let expected = stop_after.map_or(steps, |s| s.min(steps));
                        prop_assert_eq!(ran, expected);
                    }
                }
            }
        }
    }
}
