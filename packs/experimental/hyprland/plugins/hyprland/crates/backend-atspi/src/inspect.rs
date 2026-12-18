//! Read-only context for confirmation prompts: the line at the caret of the
//! focused text element (a terminal's command line, when the terminal
//! exposes AT-SPI `Text`), and the names of the items selected in a window's
//! views (AT-SPI `Selection`). Both work on a finished [`Walk`] and never
//! change anything in the application. Password fields are never read.

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::selection::SelectionProxy;
use atspi::proxy::text::TextProxy;
use atspi::{Granularity, Interface};

use crate::model::NodeRef;
use crate::walk::{Node, Walk};
use crate::{A11y, Result};

/// Roles whose `Selection` is about content (files, rows, icons), not
/// navigation (tabs, menus, toolbars).
pub const SELECTION_VIEW_ROLES: &[&str] = &[
    "list",
    "list box",
    "table",
    "tree",
    "tree table",
    "layered pane",
    "icon view",
    "grid",
];

/// The focused, non-password element of `walk` that exposes `Text`.
fn focused_text(walk: &Walk) -> Option<&Node> {
    walk.elements
        .iter()
        .filter(|e| e.states.iter().any(|s| s == "focused") && e.role != "password text")
        .filter_map(|e| walk.node(e.id))
        .find(|n| n.interfaces.contains(Interface::Text))
}

impl A11y {
    /// The line at the caret of the focused text element of `walk`, without
    /// its line break; `None` when no focused element exposes `Text`.
    pub async fn focused_line(&self, walk: &Walk) -> Result<Option<String>> {
        let Some(node) = focused_text(walk) else {
            return Ok(None);
        };
        let t = self.proxy::<TextProxy<'static>>(&node.obj).await?;
        let caret = match t.caret_offset().await {
            Ok(c) if c >= 0 => c,
            _ => t.character_count().await?.saturating_sub(1).max(0),
        };
        let (line, _, _) = t.get_string_at_offset(caret, Granularity::Line).await?;
        let line = line.trim_end_matches(['\n', '\r']).to_owned();
        Ok(Some(line))
    }

    /// Names of the selected items of the content views in `walk` (at most
    /// `max`, in view order); `None` when no such view exposes `Selection`.
    pub async fn selected_names(&self, walk: &Walk, max: usize) -> Result<Option<Vec<String>>> {
        let mut views: Vec<&Node> = walk
            .nodes()
            .filter(|n| {
                n.interfaces.contains(Interface::Selection)
                    && SELECTION_VIEW_ROLES.contains(&n.role.as_str())
            })
            .collect();
        views.sort_by_key(|n| n.id);
        if views.is_empty() {
            return Ok(None);
        }
        let mut names = Vec::new();
        for v in views {
            let s = self.proxy::<SelectionProxy<'static>>(&v.obj).await?;
            let n = s.n_selected_children().await.unwrap_or(0);
            for i in 0..n {
                if names.len() >= max {
                    return Ok(Some(names));
                }
                let Ok(child) = s.get_selected_child(i).await else {
                    continue;
                };
                let Some(r) = NodeRef::from_object(&child) else {
                    continue;
                };
                let acc = self.proxy::<AccessibleProxy<'static>>(&r).await?;
                let name = acc.name().await.unwrap_or_default();
                if !name.trim().is_empty() {
                    names.push(name);
                }
            }
        }
        Ok(Some(names))
    }
}
