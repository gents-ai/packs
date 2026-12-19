//! Matching a compositor window to its top-level accessible ("frame").
//!
//! # Heuristic
//!
//! AT-SPI has no window id that the compositor knows, so the match uses what
//! both sides see, strongest evidence first:
//!
//! 1. **pid.** Candidate apps are those whose a11y bus connection belongs to
//!    the window's pid (`GetConnectionUnixProcessID`). If no app matches (e.g.
//!    a sandboxed app whose pid is namespaced), every app's frames are
//!    considered but only an **exact** title match is accepted.
//! 2. **Role.** Within those apps, the application root's children with a
//!    window-like role (`frame`, `window`, `dialog`, `alert`, `file chooser`)
//!    are preferred; if there are none, every child is a candidate.
//! 3. **One candidate** wins outright (`OnlyFrame`).
//! 4. Otherwise each candidate is **scored**: exact title (trimmed) 100;
//!    partial title (one contains the other; Chromium-style suffixes such as
//!    `" - Chromium"`) 50; logical size within [`SIZE_TOLERANCE`] px of the
//!    Hyprland `size` 20; the `active` state 5 as a tie-breaker. The best
//!    non-zero score wins; a tie is returned with `ambiguous = true` (the first
//!    candidate in registry order), and no evidence at all is `None`.
//!
//! Multi-window, single-process apps (Chromium) are the hard case: their
//! frames share a pid, so title is decisive and size separates equal titles.

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::{CoordType, Interface, Role, State};
use futures_util::future::join_all;

use crate::apps::AppInfo;
use crate::model::{NodeRef, role_name};
use crate::{A11y, Result};

/// Size difference (logical px, per axis) still considered a match.
pub const SIZE_TOLERANCE: u32 = 8;

/// What the compositor knows about a window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowHint {
    /// Owning process.
    pub pid: u32,
    /// Title.
    pub title: String,
    /// Logical size (Hyprland `size`).
    pub size: (u32, u32),
}

/// A top-level accessible that might be the window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameCandidate {
    /// Pid of the owning app's bus connection.
    pub pid: Option<u32>,
    /// Accessible name.
    pub name: String,
    /// Role name.
    pub role: String,
    /// Size from `CoordType::Window` extents.
    pub size: Option<(u32, u32)>,
    /// Has the `active` state.
    pub active: bool,
}

/// Why a frame was picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchReason {
    /// The only window-like frame of the process.
    OnlyFrame,
    /// Exact title.
    Title,
    /// Partial title.
    TitlePartial,
    /// Size only.
    Size,
    /// Only the `active` state distinguished it.
    Active,
}

/// Result of [`pick_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    /// Index into the candidates.
    pub index: usize,
    /// Strongest evidence.
    pub reason: MatchReason,
    /// Another candidate scored the same.
    pub ambiguous: bool,
}

/// A matched frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameMatch {
    /// The frame accessible.
    pub frame: NodeRef,
    /// Its application.
    pub app: AppInfo,
    /// The frame's accessible name.
    pub name: String,
    /// Its role name.
    pub role: String,
    /// Strongest evidence.
    pub reason: MatchReason,
    /// Another frame scored the same.
    pub ambiguous: bool,
}

const WINDOW_ROLES: &[&str] = &["frame", "window", "dialog", "alert", "file chooser"];

fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn size_matches(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0.abs_diff(b.0) <= SIZE_TOLERANCE && a.1.abs_diff(b.1) <= SIZE_TOLERANCE
}

/// Picks the frame for `win` among `cands` (see the module docs).
pub fn pick_frame(win: &WindowHint, cands: &[FrameCandidate]) -> Option<Pick> {
    let title = norm(&win.title);
    let by_pid: Vec<usize> = (0..cands.len())
        .filter(|&i| cands[i].pid == Some(win.pid))
        .collect();
    let pid_matched = !by_pid.is_empty();
    let mut pool = if pid_matched {
        by_pid
    } else {
        (0..cands.len())
            .filter(|&i| !title.is_empty() && norm(&cands[i].name) == title)
            .collect()
    };
    let windowish: Vec<usize> = pool
        .iter()
        .copied()
        .filter(|&i| WINDOW_ROLES.contains(&cands[i].role.as_str()))
        .collect();
    if !windowish.is_empty() {
        pool = windowish;
    }
    match pool.len() {
        0 => return None,
        1 => {
            let reason = if pid_matched {
                MatchReason::OnlyFrame
            } else {
                MatchReason::Title
            };
            return Some(Pick {
                index: pool[0],
                reason,
                ambiguous: false,
            });
        }
        _ => {}
    }
    let score = |c: &FrameCandidate| -> (u32, MatchReason) {
        let name = norm(&c.name);
        let (mut s, mut r) = (0, MatchReason::Active);
        if !title.is_empty() && name == title {
            (s, r) = (100, MatchReason::Title);
        } else if !title.is_empty()
            && name.len() >= 3
            && (title.contains(&name) || name.contains(&title))
        {
            (s, r) = (50, MatchReason::TitlePartial);
        }
        if c.size.is_some_and(|sz| size_matches(sz, win.size)) {
            if s == 0 {
                r = MatchReason::Size;
            }
            s += 20;
        }
        if c.active {
            s += 5;
        }
        (s, r)
    };
    let scored: Vec<(usize, u32, MatchReason)> = pool
        .iter()
        .map(|&i| {
            let (s, r) = score(&cands[i]);
            (i, s, r)
        })
        .collect();
    let best = scored.iter().map(|x| x.1).max().unwrap_or(0);
    if best == 0 {
        return None;
    }
    let mut winners = scored.iter().filter(|x| x.1 == best);
    let (index, _, reason) = *winners.next()?;
    Some(Pick {
        index,
        reason,
        ambiguous: winners.next().is_some(),
    })
}

impl A11y {
    /// Top-level accessibles of `app` with their match features.
    pub async fn frames(&self, app: &AppInfo) -> Result<Vec<(NodeRef, FrameCandidate)>> {
        let root = self.proxy::<AccessibleProxy<'static>>(&app.root).await?;
        let kids: Vec<NodeRef> = root
            .get_children()
            .await?
            .iter()
            .filter_map(NodeRef::from_object)
            .collect();
        let out = join_all(kids.into_iter().map(|k| async move {
            let acc = self.proxy::<AccessibleProxy<'static>>(&k).await.ok()?;
            let (name, role, state, ifaces) = tokio::join!(
                acc.name(),
                acc.get_role(),
                acc.get_state(),
                acc.get_interfaces()
            );
            let size = if ifaces.is_ok_and(|i| i.contains(Interface::Component)) {
                let comp = self.proxy::<ComponentProxy<'static>>(&k).await.ok()?;
                comp.get_extents(CoordType::Window)
                    .await
                    .ok()
                    .map(|(_, _, w, h)| {
                        (u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0))
                    })
            } else {
                None
            };
            let cand = FrameCandidate {
                pid: app.pid,
                name: name.unwrap_or_default(),
                role: role_name(role.unwrap_or(Role::Invalid)),
                size,
                active: state.is_ok_and(|s| s.contains(State::Active)),
            };
            Some((k, cand))
        }))
        .await;
        Ok(out.into_iter().flatten().collect())
    }

    /// Finds the frame accessible of a compositor window (see the module docs).
    pub async fn find_frame(&self, win: &WindowHint) -> Result<Option<FrameMatch>> {
        let apps = self.apps().await?;
        let by_pid: Vec<&AppInfo> = apps.iter().filter(|a| a.pid == Some(win.pid)).collect();
        let scan: Vec<&AppInfo> = if by_pid.is_empty() {
            apps.iter().collect()
        } else {
            by_pid
        };
        let lists = join_all(scan.iter().map(|a| self.frames(a))).await;
        let mut refs = Vec::new();
        let mut cands = Vec::new();
        for (app, list) in scan.iter().zip(lists) {
            for (node, cand) in list.unwrap_or_default() {
                refs.push(((*app).clone(), node));
                cands.push(cand);
            }
        }
        Ok(pick_frame(win, &cands).map(|p| {
            let (app, frame) = refs.swap_remove(p.index);
            let c = &cands[p.index];
            FrameMatch {
                frame,
                app,
                name: c.name.clone(),
                role: c.role.clone(),
                reason: p.reason,
                ambiguous: p.ambiguous,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(pid: u32, name: &str, role: &str, size: Option<(u32, u32)>) -> FrameCandidate {
        FrameCandidate {
            pid: Some(pid),
            name: name.into(),
            role: role.into(),
            size,
            active: false,
        }
    }

    fn win(pid: u32, title: &str, size: (u32, u32)) -> WindowHint {
        WindowHint {
            pid,
            title: title.into(),
            size,
        }
    }

    #[test]
    fn single_frame_of_the_pid_wins() {
        let c = [
            cand(1, "Other", "frame", None),
            cand(2, "Document Viewer", "frame", Some((875, 600))),
        ];
        let p = pick_frame(&win(2, "Something else", (1, 1)), &c).unwrap();
        assert_eq!(
            (p.index, p.reason, p.ambiguous),
            (1, MatchReason::OnlyFrame, false)
        );
    }

    #[test]
    fn title_separates_windows_of_one_process() {
        let c = [
            cand(7, "New Tab - Chromium", "frame", Some((781, 981))),
            cand(7, "clicked - Chromium", "frame", Some((781, 981))),
        ];
        let p = pick_frame(&win(7, "clicked - Chromium", (781, 981)), &c).unwrap();
        assert_eq!(
            (p.index, p.reason, p.ambiguous),
            (1, MatchReason::Title, false)
        );
        // Accessible name without the app suffix still matches partially.
        let c = [
            cand(7, "New Tab", "frame", None),
            cand(7, "clicked", "frame", None),
        ];
        let p = pick_frame(&win(7, "clicked - Chromium", (781, 981)), &c).unwrap();
        assert_eq!((p.index, p.reason), (1, MatchReason::TitlePartial));
    }

    #[test]
    fn size_breaks_title_ties_and_ties_are_flagged() {
        let c = [
            cand(7, "Untitled", "frame", Some((400, 300))),
            cand(7, "Untitled", "frame", Some((800, 600))),
        ];
        let p = pick_frame(&win(7, "Untitled", (803, 598)), &c).unwrap();
        assert_eq!((p.index, p.ambiguous), (1, false));
        let p = pick_frame(&win(7, "Untitled", (100, 100)), &c).unwrap();
        assert_eq!((p.index, p.ambiguous), (0, true));
        let p = pick_frame(&win(7, "Nope", (800, 600)), &c).unwrap();
        assert_eq!((p.index, p.reason), (1, MatchReason::Size));
    }

    #[test]
    fn no_evidence_is_none() {
        let c = [cand(7, "A", "frame", None), cand(7, "B", "frame", None)];
        assert_eq!(pick_frame(&win(7, "Zzz", (1, 1)), &c), None);
        assert_eq!(pick_frame(&win(7, "Zzz", (1, 1)), &[]), None);
    }

    #[test]
    fn window_roles_are_preferred() {
        let c = [
            cand(3, "tooltip", "tool tip", None),
            cand(3, "Main", "frame", None),
        ];
        assert_eq!(pick_frame(&win(3, "x", (1, 1)), &c).unwrap().index, 1);
    }

    #[test]
    fn without_pid_match_only_exact_titles_count() {
        let c = [
            cand(9, "Notes - App", "frame", None),
            cand(9, "Notes", "frame", None),
        ];
        let p = pick_frame(&win(100, "Notes", (1, 1)), &c).unwrap();
        assert_eq!((p.index, p.reason), (1, MatchReason::Title));
        assert_eq!(pick_frame(&win(100, "Note", (1, 1)), &c), None);
    }
}
