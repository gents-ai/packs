//! Mapping Hyprland state onto `desktop-core` types: stable `wN` refs,
//! monitors/workspaces/windows, and compositor binds as [`Chord`]s.

use std::collections::HashMap;

use desktop_backend::Desktop;
use desktop_core::grammar::Chord;
use desktop_core::protocol::{MonitorInfo, WindowInfo, WorkspaceInfo};
use desktop_core::{Rect, WindowRef};

use crate::models::{Bind, Client, Monitor, Workspace};

/// Assigns `wN` refs to windows, stable for the daemon's lifetime.
///
/// A window is keyed by both its `stableId` and its `address`; seeing either
/// again yields the same ref. Refs are never reused.
#[derive(Debug, Default)]
pub struct RefMap {
    next: u32,
    by_key: HashMap<String, WindowRef>,
    addresses: HashMap<WindowRef, String>,
}

impl RefMap {
    /// An empty map; the first window gets `w1`.
    pub fn new() -> Self {
        Self::default()
    }

    /// The ref for a window, assigning the next one when it is new. `None`
    /// once [`WindowRef::MAX`] refs were handed out.
    pub fn assign(&mut self, address: &str, stable_id: Option<&str>) -> Option<WindowRef> {
        let akey = format!("a:{address}");
        let skey = stable_id.map(|s| format!("s:{s}"));
        let known = skey
            .as_ref()
            .and_then(|k| self.by_key.get(k))
            .or_else(|| self.by_key.get(&akey))
            .copied();
        let r = match known {
            Some(r) => r,
            None => {
                let r = WindowRef::new(self.next + 1)?;
                self.next += 1;
                r
            }
        };
        self.by_key.insert(akey, r);
        if let Some(k) = skey {
            self.by_key.insert(k, r);
        }
        self.addresses.insert(r, address.to_owned());
        Some(r)
    }

    /// The last known address of a ref.
    pub fn address(&self, r: WindowRef) -> Option<&str> {
        self.addresses.get(&r).map(String::as_str)
    }
}

/// Raw query results that make up one [`Desktop`].
#[derive(Debug, Clone, Default)]
pub struct RawState {
    /// `j/clients`.
    pub clients: Vec<Client>,
    /// `j/workspaces`.
    pub workspaces: Vec<Workspace>,
    /// `j/monitors`.
    pub monitors: Vec<Monitor>,
    /// Address of `j/activewindow`, if any.
    pub active_window: Option<String>,
}

fn clamp_u32(v: i64) -> u32 {
    u32::try_from(v.max(0)).unwrap_or(u32::MAX)
}

/// Logical (layout) geometry of a monitor: mode size divided by scale, with
/// width and height swapped for 90°/270° transforms.
pub fn monitor_geometry(m: &Monitor) -> Rect {
    let scale = if m.scale > 0.0 { m.scale } else { 1.0 };
    let (w, h) = if m.transform % 2 == 1 {
        (m.height, m.width)
    } else {
        (m.width, m.height)
    };
    let logical = |v: u32| (f64::from(v) / scale).round() as u32;
    Rect::new(m.x, m.y, logical(w), logical(h))
}

/// Builds the desktop model; mapped windows only, in Hyprland's order.
pub fn build_desktop(refs: &mut RefMap, raw: &RawState) -> Desktop {
    let enabled = || raw.monitors.iter().filter(|m| !m.disabled);
    let visible = |name: &str| {
        enabled().any(|m| m.active_workspace.name == name || m.special_workspace.name == name)
    };
    let monitors = enabled()
        .map(|m| MonitorInfo {
            name: m.name.clone(),
            geometry: monitor_geometry(m),
            scale: m.scale,
            focused: m.focused,
            active_workspace: m.active_workspace.name.clone(),
        })
        .collect();
    let workspaces = raw
        .workspaces
        .iter()
        .map(|w| WorkspaceInfo {
            name: w.name.clone(),
            monitor: w.monitor.clone(),
            windows: w.windows,
            visible: visible(&w.name),
        })
        .collect();
    let windows = raw
        .clients
        .iter()
        .filter(|c| c.mapped && !c.address.is_empty())
        .filter_map(|c| {
            let id = refs.assign(&c.address, c.stable_id.as_deref())?;
            Some(WindowInfo {
                id,
                address: c.address.clone(),
                pid: clamp_u32(c.pid),
                class: c.class.clone(),
                title: c.title.clone(),
                workspace: c.workspace.name.clone(),
                monitor: raw
                    .monitors
                    .iter()
                    .find(|m| m.id == c.monitor)
                    .map(|m| m.name.clone())
                    .unwrap_or_default(),
                geometry: Rect::new(
                    c.at[0],
                    c.at[1],
                    clamp_u32(c.size[0].into()),
                    clamp_u32(c.size[1].into()),
                ),
                focused: raw.active_window.as_deref() == Some(c.address.as_str()),
                // Filled in by `observe` once a frame is matched.
                a11y: false,
                toplevel_id: c.stable_id.clone(),
                focus_rank: u32::try_from(c.focus_history_id).ok(),
            })
        })
        .collect();
    Desktop {
        monitors,
        workspaces,
        windows,
    }
}

/// Keyboard binds as chords. Mouse, switch, catch-all and keycode-only binds
/// are skipped (they cannot collide with a `key` command); returns the chords
/// and the number of binds skipped.
pub fn bind_chords(binds: &[Bind]) -> (Vec<Chord>, usize) {
    let mut chords = Vec::new();
    let mut skipped = 0;
    for b in binds {
        match (!b.mouse && !b.catch_all)
            .then(|| Chord::from_xkb(b.modmask, &b.key).ok())
            .flatten()
        {
            Some(c) => {
                if !chords.contains(&c) {
                    chords.push(c);
                }
            }
            None => skipped += 1,
        }
    }
    (chords, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::parse;

    fn fixture_state() -> RawState {
        let fx = |s: &str| {
            std::fs::read_to_string(format!(
                "{}/tests/fixtures/{s}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap()
        };
        let active: Client = parse(&fx("activewindow")).unwrap();
        RawState {
            clients: parse(&fx("clients")).unwrap(),
            workspaces: parse(&fx("workspaces")).unwrap(),
            monitors: parse(&fx("monitors")).unwrap(),
            active_window: Some(active.address),
        }
    }

    #[test]
    fn refs_are_stable_and_never_reused() {
        let mut m = RefMap::new();
        let w1 = m.assign("0xa", Some("100")).unwrap();
        let w2 = m.assign("0xb", None).unwrap();
        assert_eq!((w1.to_string(), w2.to_string()), ("w1".into(), "w2".into()));
        assert_eq!(m.assign("0xa", Some("100")), Some(w1));
        // Same stableId at a new address (re-mapped surface) keeps the ref.
        assert_eq!(m.assign("0xc", Some("100")), Some(w1));
        assert_eq!(m.address(w1), Some("0xc"));
        // The old address still resolves to the same ref.
        assert_eq!(m.assign("0xa", None), Some(w1));
        assert_eq!(m.assign("0xd", Some("101")).unwrap().get(), 3);
    }

    #[test]
    fn ref_space_exhaustion_is_graceful() {
        let mut m = RefMap::new();
        for i in 0..WindowRef::MAX {
            assert!(m.assign(&format!("0x{i:x}"), None).is_some());
        }
        assert_eq!(m.assign("0xffffff", None), None);
        assert!(
            m.assign("0x0", None).is_some(),
            "known windows keep working"
        );
    }

    #[test]
    fn desktop_from_fixtures() {
        let raw = fixture_state();
        let mut refs = RefMap::new();
        let d = build_desktop(&mut refs, &raw);
        let mon = &d.monitors[0];
        assert_eq!(
            (mon.name.as_str(), mon.geometry),
            ("eDP-1", Rect::new(0, 0, 1600, 1040))
        );
        assert!(mon.focused);
        assert_eq!(
            d.windows.len(),
            raw.clients.iter().filter(|c| c.mapped).count()
        );
        assert_eq!(d.windows.iter().filter(|w| w.focused).count(), 1);
        assert!(
            d.windows
                .iter()
                .all(|w| w.monitor == "eDP-1" && w.address.starts_with("0x"))
        );
        let gents = d
            .workspaces
            .iter()
            .find(|w| w.name == "special:gents")
            .unwrap();
        assert!(!gents.visible && gents.windows >= 1);
        assert!(d.workspaces.iter().any(|w| w.visible));
        // Rebuilding keeps every ref.
        let again = build_desktop(&mut refs, &raw);
        let ids = |d: &Desktop| {
            d.windows
                .iter()
                .map(|w| (w.id, w.address.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&d), ids(&again));
        // Refs follow Hyprland's order from w1.
        assert_eq!(d.windows[0].id.to_string(), "w1");
    }

    #[test]
    fn rotated_monitor_geometry() {
        let m = Monitor {
            width: 2560,
            height: 1440,
            scale: 2.0,
            transform: 1,
            x: 100,
            ..Default::default()
        };
        assert_eq!(monitor_geometry(&m), Rect::new(100, 0, 720, 1280));
    }

    #[test]
    fn binds_from_fixture() {
        let binds: Vec<Bind> = parse(include_str!("../tests/fixtures/binds.json")).unwrap();
        let (chords, skipped) = bind_chords(&binds);
        assert!(chords.len() > 50, "{}", chords.len());
        assert!(skipped > 0, "mouse/switch binds are skipped");
        let has = |s: &str| chords.contains(&s.parse::<Chord>().unwrap());
        assert!(has("XF86AudioRaiseVolume"));
        assert!(
            has("super+Return"),
            "{:?}",
            chords.iter().map(ToString::to_string).collect::<Vec<_>>()
        );
        // No duplicates.
        let mut sorted = chords.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), chords.len());
    }
}
